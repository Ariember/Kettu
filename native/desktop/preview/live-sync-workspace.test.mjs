// Two disposable profiles, a fake vault, and synthetic documents only.
import assert from 'node:assert/strict'
import { mkdir, readdir, readFile, writeFile, link, unlink } from 'node:fs/promises'
import path from 'node:path'
import { runnerImport } from './host-import.mjs'
import { verifyComparisons } from './live-sync-comparison.test.mjs'

const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
const load = async (file) =>
  (
    await runnerImport(path.join(import.meta.dirname, file), {
      resolve: { alias },
      logLevel: 'silent',
    })
  ).module

export async function verifyWorkspaceSync({ root, LiveConfigSync, fakeSettings, vault, cipher }) {
  await verifyComparisons(load)
  const { createWorkspaceSync, restoreChanges } = await load('live-sync-workspace.ts')
  const { comparisonRequest, projectComparison } = await load('live-sync-comparison.ts')
  const compareRequest = (snapshot, index = 0) => ({
    action: 'syncCompare',
    revision: snapshot.revision,
    ticket: snapshot.workspace.compareTicket,
    entries: [{ index, reference: snapshot.workspace.conflicts[index].reference }],
  })
  const { projectWorkspace, WorkspaceReview, parseReviewRequest } =
    await load('live-sync-review.ts')
  const review = new WorkspaceReview({ workflows: true }, { supported: ['workflows'] })
  review.bind({ readLocalInput: async () => ({ workflows: [] }) })
  let stale = true
  const approvals = ['first', 'second', 'third'].map((id) => ({
    id,
    domain: 'workflows',
    itemId: id,
  }))
  const accepted = []
  const manager = {
    listPendingApprovals: async () => approvals,
    listConflicts: async () => [],
    reviewedRemoteUnchanged: async (_domain, itemId) => !stale || itemId !== 'third',
    approveExecutables: async (ids) => {
      accepted.push(...ids)
      return ids
    },
  }
  await review.refresh(manager)
  for (const index of [[], [0, 0], [1, 0], [0, -1], [0, '1'], [0, 32]]) {
    assert.throws(() => parseReviewRequest({ choice: 'approve', index }), {
      code: 'invalid_request',
    })
  }
  assert.throws(() => parseReviewRequest({ choice: 'remote', index: [0] }), {
    code: 'invalid_request',
  })
  const approve = parseReviewRequest({ choice: 'approve', index: [0, 2] })
  await assert.rejects(
    review.decide(manager, approve, 'device', () => {}),
    { code: 'conflict' },
  )
  assert.deepEqual(accepted, [])
  stale = false
  await review.decide(manager, approve, 'device', () => {})
  assert.deepEqual(accepted, ['first', 'third'])
  const make = async (id, capabilities = {}) => {
    const profile = path.join(root, 'workspace-' + id)
    await mkdir(path.join(profile, 'marketplace', 'commands'), { recursive: true })
    await mkdir(path.join(profile, 'workflows'), { recursive: true })
    await mkdir(path.join(profile, 'state'), { recursive: true })
    await writeFile(
      path.join(profile, 'state', 'workflows.json'),
      JSON.stringify({ entries: { 'internal-item': { origin: { kind: 'plugin' } } } }),
    )
    const settings = fakeSettings()
    settings.readTrustedSnapshot = async () => settings.snapshot()
    const scopes = []
    const runtime = {
      profile,
      settings,
      configSync: {
        readSnapshot: async (selected) => {
          scopes.push([...selected])
          return { unavailableScopes: [] }
        },
        applyChanges: async (change) => {
          assert.deepEqual(
            change,
            change.workflowDeletes
              ? { refreshWorkflows: true, workflowDeletes: ['remote-flow'] }
              : { refreshWorkflows: true },
          )
          return { warnings: [] }
        },
      },
    }
    if (capabilities.bridge) runtime.configSync = capabilities.bridge
    const workspace = createWorkspaceSync(runtime, undefined, capabilities.secrets)
    let code
    const sync = new LiveConfigSync({
      profile,
      cloud: () => true,
      accountId: () => 'workspace-fixture-owner',
      deviceId: async () => id,
      ...(capabilities.hostId ? { hostId: async () => capabilities.hostId } : {}),
      ...(capabilities.hostName ? { hostName: () => capabilities.hostName } : {}),
      workspace,
      settings,
      cipher,
      ready: async () => {},
      publish: () => {},
      backend: (_, owner, signal) => {
        assert.equal(owner, 'workspace-fixture-owner')
        return vault.createBackend(signal)
      },
      copyRecoveryCode: async (value) => {
        code = value
      },
    })
    const command = path.join(profile, 'marketplace', 'commands', 'local-note.md')
    const workflow = path.join(profile, 'workflows', 'remote-flow.yaml')
    const plugin = path.join(profile, 'workflows', 'internal-item.yaml')
    const call = async (before, action, patch = {}) => {
      const next = await sync.handle({
        action,
        ...(before ? { confirmed: true, revision: before.revision } : {}),
        ...patch,
      })
      if (next.workspace) assert.deepEqual(projectWorkspace(next.workspace), next.workspace)
      assert.doesNotMatch(
        JSON.stringify(next),
        /local-note|workspace-fixture-owner|internal-item|remote-flow|do-not-project|KTSK-|sensitive-id|synthetic-credential/,
      )
      return next
    }
    return {
      workspace,
      settings,
      runtime,
      code: () => code,
      scopes,
      command,
      workflow,
      plugin,
      status: () => call(undefined, 'syncStatus'),
      compare: (request) => sync.compare(request),
      call,
      close: () => sync.close(),
      configure: (before, preferences) => call(before, 'syncConfigure', { preferences }),
      run: (before) => call(before, 'syncNow', { extras: ['collections', 'collectionsOnly'] }),
      decide: (before, choice = 'apply') => call(before, 'syncReview', { choice, index: 0 }),
    }
  }
  const source = await make('workspace-a')
  const target = await make('workspace-b')
  const prefs = {
    enabled: true,
    relayPush: false,
    executableGate: true,
    settings: false,
    clientPrefs: false,
    layout: false,
    usage: false,
    terminal: false,
    collections: { commandsRoles: true, workflows: true },
  }
  try {
    await writeFile(source.command, 'do-not-project initial version\n')
    await writeFile(
      source.workflow,
      'name: Test\nsteps:\n  - id: s1\n    by: agent\n    prompt: Demo\n',
    )
    await writeFile(source.plugin, 'Plugin content must not sync.\n')
    let a = await source.call(await source.status(), 'syncCreate')
    assert.equal(a.hasKey, true)
    assert.ok(a.workspace.supported.includes('commandsRoles'))
    assert.ok(!a.workspace.supported.includes('sshBookmarks'))
    for (const collections of [
      { botPersonasBackupOnly: true },
      { routines: false },
      { deviceKeys: true },
      { actors: true },
    ]) {
      await assert.rejects(source.configure(a, { ...prefs, collections }), {
        code: 'invalid_request',
      })
    }
    await assert.rejects(source.configure(a, { ...prefs, collections: { sshBookmarks: true } }), {
      code: 'operation_restricted',
    })
    await assert.rejects(source.configure(a, { ...prefs, collections: { secrets: true } }), {
      code: 'operation_restricted',
    })
    a = await source.configure(a, prefs)
    assert.equal(a.state, 'ready', JSON.stringify(a))
    assert.equal(a.workspace.changes, undefined)
    assert.equal(vault.putCalls, 2)
    assert.ok(source.scopes.every((s) => s.length === 1 && s[0] === 'workflows'))
    await writeFile(source.command, 'do-not-project revised\n')
    a = await source.run(a)
    assert.equal(a.state, 'ready', JSON.stringify(a))
    assert.equal(a.workspace.changes, undefined)
    assert.equal(vault.putCalls, 3)
    a = await source.call(a, 'syncCopy')
    assert.ok(source.code())
    let b = await target.call(await target.status(), 'syncRestore', { recoveryCode: source.code() })
    assert.ok(b.hasKey, JSON.stringify(b))
    b = await target.configure(b, prefs)
    assert.equal(await readFile(target.command, 'utf8'), 'do-not-project revised\n')
    await assert.rejects(readFile(target.workflow), { code: 'ENOENT' })
    assert.equal(b.problem, 'review')
    assert.equal(b.workspace.changes, undefined)
    assert.deepEqual(
      b.workspace.approvals?.map((x) => x.collection),
      ['workflows'],
      JSON.stringify(b),
    )
    // Pure additions onto an empty workspace do not overwrite local state, so no backup is created.
    assert.equal(b.backupCount ?? 0, 0)
    const remoteFlow = [...vault.items.values()].find((entry) => entry.domain === 'workflows')
    assert.ok(remoteFlow)
    const version = remoteFlow.etag
    remoteFlow.etag = 'replaced'
    b = await target.decide(b, 'approve')
    assert.equal(b.problem, 'conflict')
    await assert.rejects(readFile(target.workflow), { code: 'ENOENT' })
    remoteFlow.etag = version
    b = await target.run(b)
    assert.deepEqual(
      b.workspace.approvals.map((x) => x.collection),
      ['workflows'],
    )
    b = await target.decide(b, 'approve')
    assert.equal(await readFile(target.workflow, 'utf8'), await readFile(source.workflow, 'utf8'))
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(b.workspace.approvals, undefined)
    assert.ok(b.backupCount >= 1)
    assert.deepEqual(target.settings.appliedPatches, [])
    const lists = vault.listCalls
    b = await target.call(b, 'syncRollback', {
      backup: 0,
      extras: ['collections', 'collectionsOnly'],
    })
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(b.rolledBack, true, JSON.stringify(b))
    assert.equal(b.workspace.changes, undefined)
    assert.equal(vault.listCalls, lists, 'rollback must stay local')
    await assert.rejects(readFile(target.workflow), { code: 'ENOENT' })

    // Overwriting an existing local item during a normal sync automatically creates a pre-sync
    // backup so the user can roll back locally without touching the cloud vault.
    const backupsBeforeOverwrite = b.backupCount ?? 0
    await writeFile(source.command, 'do-not-project overwritten by cloud\n')
    a = await source.run(a)
    assert.equal(a.state, 'ready', JSON.stringify(a))
    b = await target.run(b)
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(await readFile(target.command, 'utf8'), 'do-not-project overwritten by cloud\n')
    assert.ok(b.backupCount > backupsBeforeOverwrite, JSON.stringify(b))
    const listsBeforeOverwriteRollback = vault.listCalls
    b = await target.call(b, 'syncRollback', {
      backup: 0,
      extras: ['collections', 'collectionsOnly'],
    })
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(b.rolledBack, true, JSON.stringify(b))
    assert.equal(vault.listCalls, listsBeforeOverwriteRollback, 'rollback must stay local')
    assert.equal(await readFile(target.command, 'utf8'), 'do-not-project revised\n')

    // Domain edits made while a collection is switched off cannot be
    // overwritten by a cloud update; true concurrent conflicts still require a user choice.
    const disabled = { ...prefs, collections: { workflows: true } }
    const onlyCommands = { ...prefs, collections: { commandsRoles: true } }
    b = await target.configure(b, disabled)
    await writeFile(target.command, 'do-not-project local while off\n')
    await writeFile(source.command, 'do-not-project cloud update\n')
    a = await source.run(a)
    assert.equal(a.state, 'ready', JSON.stringify(a))
    b = await target.configure(b, onlyCommands)
    b = await target.run(b)
    assert.equal(b.problem, 'conflict', JSON.stringify(b))
    assert.deepEqual(
      b.workspace.conflicts?.map((x) => x.collection),
      ['commandsRoles'],
      JSON.stringify(b),
    )
    const compared = compareRequest(b)
    assert.deepEqual(comparisonRequest(compared), compared)
    const beforeCompareList = vault.listCalls
    const preview = projectComparison(await target.compare(compared), compared)
    assert.equal(preview.items[0].local.text, await readFile(target.command, 'utf8'))
    assert.equal(preview.items[0].remote.text, await readFile(source.command, 'utf8'))
    assert.equal(vault.listCalls, beforeCompareList, 'comparison is local only')
    assert.doesNotMatch(
      JSON.stringify(preview),
      /workspace-fixture-owner|local-note|remote-flow|KTSK-|synthetic-credential/,
    )
    await assert.rejects(source.compare(compared), { code: 'conflict' })
    for (const stale of [
      { revision: compared.revision + 1 },
      { ticket: 'b'.repeat(32) },
      { entries: [{ ...compared.entries[0], index: 1 }] },
      { entries: [{ ...compared.entries[0], reference: '00000000' }] },
    ]) {
      await assert.rejects(target.compare({ ...compared, ...stale }), { code: 'conflict' })
    }
    assert.throws(() => comparisonRequest({ ...compared, indices: [0] }), {
      code: 'invalid_request',
    })
    assert.throws(
      () => comparisonRequest({ ...compared, entries: [...compared.entries, ...compared.entries] }),
      { code: 'invalid_request' },
    )
    assert.throws(
      () =>
        comparisonRequest({
          ...compared,
          entries: [{ ...compared.entries[0], itemId: 'command:other' }],
        }),
      { code: 'invalid_request' },
    )
    await writeFile(target.command, 'do-not-project newest edit\n')
    await assert.rejects(target.compare(compared), { code: 'conflict' })
    b = await target.decide(b, 'remote')
    assert.equal(b.problem, 'conflict')
    assert.equal(await readFile(target.command, 'utf8'), 'do-not-project newest edit\n')
    b = await target.run(b)
    assert.equal(b.workspace.conflicts.length, 1)
    b = await target.decide(b, 'local')
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(await readFile(target.command, 'utf8'), 'do-not-project newest edit\n')
    b = await target.run(b)
    assert.equal(b.state, 'ready', JSON.stringify(b))
    await writeFile(source.command, 'do-not-project source edit\n')
    a = await source.run(a)
    assert.equal(a.workspace.conflicts?.length, 1, JSON.stringify(a))
    a = await source.decide(a, 'remote')
    assert.equal(a.state, 'ready', JSON.stringify(a))
    assert.equal(await readFile(source.command, 'utf8'), 'do-not-project newest edit\n')

    await writeFile(source.command, 'do-not-project original retained\n')
    await writeFile(target.command, 'do-not-project remote sibling\nwith a second line\n')
    b = await target.run(b)
    assert.equal(b.state, 'ready', JSON.stringify(b))
    a = await source.run(a)
    assert.equal(a.workspace.conflicts[0].documents.localLines, 1)
    assert.equal(a.workspace.conflicts[0].documents.remoteLines, 2)
    const oldPreview = compareRequest(a)
    assert.equal(
      (await source.compare(oldPreview)).items[0].remote.text.split('\n')[1],
      'with a second line',
    )
    a = await source.status()
    await assert.rejects(source.compare(oldPreview), { code: 'conflict' })
    const currentPreview = compareRequest(a)
    assert.notEqual(oldPreview.ticket, currentPreview.ticket)
    a = await source.decide(a, 'both')
    await assert.rejects(source.compare(currentPreview), { code: 'conflict' })
    assert.equal(a.state, 'ready', JSON.stringify(a))
    assert.equal(await readFile(source.command, 'utf8'), 'do-not-project original retained\n')
    const files = await readdir(path.dirname(source.command))
    const copies = files.filter(
      (name) => name.startsWith('local-note-conflict-') && name.endsWith('.md'),
    )
    assert.equal(copies.length, 1)
    assert.equal(
      await readFile(path.join(path.dirname(source.command), copies[0]), 'utf8'),
      'do-not-project remote sibling\nwith a second line\n',
    )
    await verifyCredentials(make, prefs, source.code(), vault)
    await verifyBots(make, prefs, source.code(), vault)
    await verifyThemes()
    // A host alias that could not be read must never become a deletion.
    const aliases = { 'host-alias:fixture': { kind: 'host_alias' } }
    const unavailableScopes = ['hostsNetwork.hostAliases']
    const context = { domains: ['hosts-network'] }
    for (const [saved, current] of [
      [{ 'hosts-network': {}, unavailableScopes }, { 'hosts-network': aliases }],
      [{ 'hosts-network': aliases }, { 'hosts-network': {}, unavailableScopes }],
    ]) {
      const delta = restoreChanges(saved, current, { hostsNetwork: true }, context)
      assert.deepEqual(delta, { settings: {}, upserts: [], deletes: [] })
    }
    const workspace = createWorkspaceSync(source.runtime, {
      hostSyncSupport: () => ({ hostsNetwork: true, sshBookmarks: true }),
      createHostSyncAdapter: () => ({
        readLocalInput: async () => ({ unavailableScopes }),
        applyRemoteChanges: async ({ deletes }) => ({
          deletes: deletes.map((item) => ({ ...item, status: 'deferred' })),
        }),
      }),
    })
    const network = workspace.create({ hostsNetwork: true }, 'fixture', () => {})
    assert.deepEqual((await network.readLocalInput()).unavailableScopes, unavailableScopes)
    await assert.rejects(
      network.applyRemoteChanges({
        settings: {},
        upserts: [],
        deletes: [{ domain: 'hosts-network', itemId: 'own-relay:fixture' }],
      }),
      { code: 'conflict' },
    )

    const adapter = source.workspace.create(
      { commandsRoles: true, routines: true },
      'fixture',
      () => {},
    )
    const outsider = path.join(root, 'outside-note.md')
    await link(source.command, outsider)
    await assert.rejects(adapter.readLocalInput(), { code: 'operation_restricted' })
    await unlink(outsider)
    for (const upsert of [
      { domain: 'optional', itemId: 'routine:stub', value: { kind: 'bot_persona', id: 'stub' } },
      {
        domain: 'commands-roles',
        itemId: 'command:../escape',
        value: { id: '../escape', name: '../escape', kind: 'command', content: 'bad' },
      },
      {
        domain: 'commands-roles',
        itemId: 'command:other',
        value: { id: 'local-note', name: 'local-note', kind: 'command', content: 'bad' },
      },
    ])
      await assert.rejects(
        adapter.applyRemoteChanges({ settings: {}, upserts: [upsert], deletes: [] }),
        { code: 'operation_restricted' },
      )
    assert.equal(await readFile(source.command, 'utf8'), 'do-not-project original retained\n')

    // A host refresh that finds stale legacy files or a concurrent local edit
    // cannot make the reviewed change look successful.
    const raced = await make('document-race')
    try {
      const local = raced.workspace.create({ workflows: true }, 'fixture', () => {})
      const upsert = {
        domain: 'workflows',
        itemId: 'remote-flow',
        value: { id: 'remote-flow', name: 'remote-flow', content: 'name: Reviewed\n' },
      }
      const stale = path.join(raced.runtime.profile, 'workflows', 'remote-flow.md')
      raced.runtime.configSync.applyChanges = async () => {
        await writeFile(stale, 'old copy')
        return { warnings: [] }
      }
      await assert.rejects(
        local.applyRemoteChanges({
          settings: {},
          upserts: [upsert],
          deletes: [],
        }),
        { code: 'conflict' },
      )
      assert.equal(await readFile(stale, 'utf8'), 'old copy')
      raced.runtime.configSync.applyChanges = async () => {
        await writeFile(raced.workflow, 'concurrent edit')
        return { warnings: [] }
      }
      await assert.rejects(
        local.applyRemoteChanges({
          settings: {},
          upserts: [],
          deletes: [{ domain: 'workflows', itemId: 'remote-flow' }],
        }),
        { code: 'conflict' },
      )
      assert.equal(await readFile(raced.workflow, 'utf8'), 'concurrent edit')
      await assert.rejects(
        local.applyRemoteChanges({
          settings: {},
          upserts: [upsert],
          deletes: [{ domain: 'workflows', itemId: 'Remote-Flow' }],
        }),
        { code: 'operation_restricted' },
      )
      assert.equal(await readFile(raced.workflow, 'utf8'), 'concurrent edit')
    } finally {
      await raced.close()
    }
  } finally {
    await source.close()
    await target.close()
  }
}

async function verifyCredentials(make, prefs, recoveryCode, vault) {
  const create = async (id, initial) => {
    let key = initial
    let reads = 0
    const secrets = {
      secretSyncSupported: () => true,
      createSecretSyncAdapter: () => ({
        readLocalInput: async () => {
          reads++
          return { secretsVault: { providerKeys: key ? { 'sensitive-id': key } : {} } }
        },
        applyRemoteChanges: async ({ upserts, deletes }) => {
          assert.deepEqual(deletes, [])
          assert.equal(upserts.length, 1)
          assert.equal(upserts[0].domain, 'secrets')
          assert.equal(upserts[0].itemId, 'provider-key:sensitive-id')
          key = upserts[0].value.apiKey
          return { upserts: [{ domain: 'secrets', itemId: upserts[0].itemId, status: 'applied' }] }
        },
      }),
    }
    const host = await make(id, { secrets })
    const restored = await host.call(await host.status(), 'syncRestore', { recoveryCode })
    assert.ok(restored.hasKey)
    assert.equal(reads, 0)
    return { ...host, restored, key: () => key }
  }
  const sender = await create('secure-a', 'synthetic-credential')
  const receiver = await create('secure-b', undefined)
  const selected = { ...prefs, collections: { secrets: true } }
  try {
    const initialCalls = vault.putCalls
    const first = await sender.configure(sender.restored, selected)
    assert.equal(first.state, 'ready', JSON.stringify(first))
    assert.equal(first.workspace.changes, undefined)
    assert.equal(vault.putCalls, initialCalls + 1)
    const second = await receiver.configure(receiver.restored, selected)
    assert.equal(second.state, 'ready', JSON.stringify(second))
    assert.equal(second.workspace.changes, undefined)
    assert.equal(receiver.key(), 'synthetic-credential')
    assert.equal(second.backupCount ?? 0, 0)
    const { readdir } = await import('node:fs/promises')
    for (const host of [sender, receiver]) {
      const accounts = path.join(host.runtime.profile, 'sync', 'accounts')
      for (const owner of await readdir(accounts)) {
        const state = await readFile(path.join(accounts, owner, 'state.json'), 'utf8')
        assert.ok(!state.includes('synthetic-credential'))
      }
    }
  } finally {
    await sender.close()
    await receiver.close()
  }
}
async function verifyBots(make, prefs, recoveryCode, vault) {
  const persona = {
    id: 'fixture-bot',
    name: 'do-not-project',
    handle: 'fixture',
    description: 'Synthetic',
    avatar: { kind: 'preset', preset: 'fox', palette: 'fox' },
    agentId: 'codex',
    model: null,
    effort: null,
    syncMode: 'single_host',
    limits: { maxConcurrent: 1 },
  }
  const sourceData = [{ bot: persona, roleMarkdown: 'do-not-project' }]
  const targetData = []
  let writes = 0
  const bridge = (botPersonas) => ({
    readSnapshot: async (scope) => {
      assert.deepEqual([...scope], ['optional.botPersonas'])
      return { botPersonas, unavailableScopes: [] }
    },
    applyChanges: async (request) => {
      writes++
      const [bot] = request.botUpserts
      assert.equal(bot.id, persona.id)
      assert.equal(bot.homeHostId, 'host-bot-b')
      assert.equal(bot.homeHostName, 'Bot Host B')
      assert.equal(bot.homeDeviceId, 'bot-b')
      assert.equal(bot.forceInstantiate, true)
      assert.equal(request.memoryUpserts, undefined)
      botPersonas.push({
        bot: { ...persona, homeClaimedAt: bot.homeClaimedAt },
        roleMarkdown: bot.roleMarkdown,
      })
      return { warnings: [], outcomes: { botUpserts: [{ status: 'applied' }] } }
    },
  })
  const source = await make('bot-a', {
    bridge: bridge(sourceData),
    hostId: 'host-bot-a',
    hostName: 'Bot Host A',
  })
  const target = await make('bot-b', {
    bridge: bridge(targetData),
    hostId: 'host-bot-b',
    hostName: 'Bot Host B',
  })
  const selected = { ...prefs, collections: { botPersonas: true, botPersonasBackupOnly: true } }
  try {
    let a = await source.call(await source.status(), 'syncRestore', { recoveryCode })
    a = await source.configure(a, selected)
    assert.equal(a.state, 'ready', JSON.stringify(a))
    assert.equal(a.workspace.changes, undefined)
    let b = await target.call(await target.status(), 'syncRestore', { recoveryCode })
    b = await target.configure(b, selected)
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(writes, 0)
    assert.equal(b.workspace.remoteBots, 1, JSON.stringify(b))
    assert.deepEqual(b.workspace.botHandles, ['fixture'])
    const puts = vault.putCalls
    b = await target.decide(b, 'takeover')
    assert.equal(b.state, 'ready', JSON.stringify(b))
    assert.equal(b.workspace.changes, undefined)
    assert.equal(writes, 1)
    assert.equal(targetData.length, 1)
    assert.equal(b.workspace.remoteBots, undefined)
    assert.equal(vault.putCalls, puts + 1, 'inline takeover pushes ownership claim in one step')
    const before = vault.statusCalls
    const withoutBackup = { ...prefs, collections: { botPersonas: true } }
    b = await target.configure(b, withoutBackup)
    assert.ok(vault.statusCalls > before, 'leaving backup-only mode triggers a Bot-only pass')
    assert.equal(writes, 1)
    assert.equal(b.preferences.collections.botPersonas, true)
    assert.equal(b.preferences.collections.botPersonasBackupOnly, undefined)
  } finally {
    await source.close()
    await target.close()
  }
}

async function verifyThemes() {
  const { reviewedClientPrefs, reviewClientConflict, supportsThemePreference } =
    await load('live-client-prefs.ts')
  const availability = new Map([['frost', new Set(['sounds'])]])
  const prefs = (id, mix) => ({
    kind: 'client_prefs',
    fields: { 'appearance.colorTheme': id, 'appearance.themeMix': mix },
  })
  const local = prefs('frost', { sounds: 'frost' })
  const unavailable = prefs('mobile-custom', { sounds: 'mobile-custom' })
  const peer = prefs('kettu', {})
  assert.deepEqual(reviewedClientPrefs(local, unavailable, availability), unavailable)
  assert.deepEqual(
    reviewClientConflict('fixture', local, unavailable, false, true, availability).conflict.fields,
    [],
  )
  assert.deepEqual(reviewedClientPrefs(local, peer, availability), local)
  assert.deepEqual(
    reviewClientConflict('fixture', local, peer, false, true, availability).conflict.fields.sort(),
    Object.keys(local.fields).sort(),
  )
  assert.equal(
    supportsThemePreference(availability, 'appearance.themeMix', { code: 'frost' }),
    false,
  )
  assert.equal(
    supportsThemePreference(availability, 'appearance.themeMix', {
      sounds: 'frost',
      trayIcon: true,
    }),
    true,
  )
}
