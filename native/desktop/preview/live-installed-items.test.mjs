import assert from 'node:assert/strict'
import { mkdtemp, rm, readFile, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

export async function verifyInstalledItems(LiveSettings, LiveClient) {
  const profile = await mkdtemp(join(tmpdir(), 'gpui-market-installed-'))
  const settings = new LiveSettings(profile, 'en')
  const file = join(profile, 'settings.json')
  const marker = 'host-field-no-projection'
  const applied = []
  const first = '3'.repeat(40)
  const latest = '7'.repeat(40)
  const source = {
    id: 'github:example/kit/tools/alpha',
    name: 'alpha',
    description: marker,
    source: 'github',
    origin: 'https://github.com/example/kit/tree/main/tools/alpha',
    version: first,
    agents: ['codex'],
    on: false,
  }
  const plugin = {
    ...source,
    id: 'plugin:p0123456789ab:plugin-skill',
    source: 'plugin',
    name: 'plugin-skill',
    origin: 'sample',
  }
  const communityListing = 'abcdefgh23'
  const communitySkill = {
    id: `kettu:${communityListing}`,
    name: 'community-helper',
    description: marker,
    source: 'kettu',
    origin: '@alice/community-helper',
    version: '1.0.0',
    agents: ['codex'],
    on: true,
  }
  let installs = 0
  let communityInstalls = 0
  let token = 0
  let client
  const frames = []
  let failApply = false
  const port = {
    async request(method, params) {
      switch (method) {
        case 'plugins.list':
        case 'plugins.checkUpdates':
          return { plugins: [] }
        case 'workflows.list':
          return [
            {
              id: 'workflow-demo',
              name: 'Review',
              approval: 'changed',
              problems: [],
              workflow: null,
              file: marker,
              enabled: false,
            },
          ]
        case 'market.communityInstalled':
          return {
            standings: {
              [communityListing]: {
                state: 'listed',
                current: '2.0.0',
                versions: ['1.0.0', '2.0.0'],
              },
            },
          }
        case 'market.checkSkillUpdates':
          return {
            updates: { [source.id]: { id: source.id, current: first, latest, hasUpdate: true } },
          }
        case 'market.addSkill':
          if (params.source?.kind === 'kettu') {
            assert.deepEqual(params, {
              source: { kind: 'kettu', id: communityListing },
              reviewed: { id: communitySkill.id, current: '1.0.0', next: '2.0.0' },
            })
            communityInstalls++
            return { ...communitySkill, version: '2.0.0', on: true, agents: 'all' }
          }
          assert.deepEqual(params, {
            source: { kind: 'github', url: source.origin },
            reviewed: { id: source.id, current: first, next: latest },
          })
          installs++
          return { ...source, version: latest, on: true, agents: 'all' }
        case 'market.builtinSkills':
          return {
            skills: [
              { name: 'kettu-artifacts', group: 'artifacts', enabled: true, skillMd: marker },
              { name: 'kettu-browser', group: 'browser', enabled: false, disabledByGroup: true },
            ],
          }
        case 'mcp.status':
          return {
            servers: [
              {
                builtIn: true,
                name: 'kettu',
                tools: [
                  { name: 'read_kettu_guide', locked: true, group: 'sessions' },
                  { name: 'list_artifacts', group: 'artifacts' },
                  { name: 'view_artifact', group: 'artifacts' },
                  { name: 'browser_navigate', group: 'browser' },
                  { name: 'managed_by_plugin', group: 'plugins' },
                ],
              },
            ],
          }
        default:
          assert.fail('Unexpected settings call')
      }
    },
  }
  const request = async (data) => {
    client.processLine(
      JSON.stringify({ v: 1, op: 'service', service: 'settings', id: 2, token: ++token, data }),
    )
    await client.drain()
    if (data.action === 'patch' && Object.hasOwn(data.patch, 'cloud')) {
      const sourceChange = frames.shift()
      assert.equal(sourceChange.token, 0)
      assert.equal(sourceChange.service, 'settings')
      assert.deepEqual(sourceChange.data, { event: 'desktopUpdate' })
    }
    assert.equal(frames.length, 1)
    const result = frames.pop()
    assert(!JSON.stringify(result).includes(marker))
    assert(!JSON.stringify(result).includes(source.origin))
    if (data.action !== 'checkExtensionUpdates') {
      assert(!JSON.stringify(result).includes(source.id))
    }
    return result
  }
  const edit = (operation, fields) => request({ action: 'installedItem', operation, ...fields })
  const reload = async () => {
    const restored = new LiveSettings(profile, 'en')
    await restored.load()
    return restored.snapshot()
  }
  try {
    await settings.load()
    await settings.bind(async (value) => {
      if (failApply) {
        failApply = false
        throw new Error(marker)
      }
      applied.push(value)
    })
    await settings.applyPluginMarketplaceEdit({ skillsEdit: { put: [plugin] } })
    const changes = []
    const unsubscribe = settings.onExternalChange((e) => changes.push(e))
    const original = await settings.readTrustedSnapshot()
    let checks = 0
    await assert.rejects(
      settings.applySyncedMarketplace(
        original,
        { marketplace: { disabledBuiltinSkills: ['kettu-browser'] } },
        () => {
          if (++checks === 2) throw new Error('cancel')
        },
      ),
    )
    assert.equal(checks, 2)
    assert.equal(changes.length, 0)
    assert.deepEqual((await reload()).marketplace.disabledBuiltinSkills ?? [], [])
    await settings.applySyncedMarketplace(
      original,
      {
        marketplace: { skills: [source, plugin], disabledBuiltinSkills: ['kettu-artifacts'] },
        mcp: {
          kettu: { disabledGroups: ['browser'], disabledTools: ['view_artifact'], off: ['codex'] },
        },
      },
      () => {},
    )
    assert.equal(changes.length, 1)
    assert.equal(changes[0].marketplaceChanged, true)
    assert.equal('marketplace' in changes[0].settings, false)
    assert.equal('mcp' in changes[0].settings, false)
    assert(!JSON.stringify(changes).includes(marker))
    assert(!JSON.stringify(changes).includes(source.origin))
    const initial = await reload()
    assert.deepEqual(initial.marketplace.skills, [source, plugin])
    assert.deepEqual(initial.marketplace.disabledBuiltinSkills, ['kettu-artifacts'])
    assert.deepEqual(initial.mcp.kettu.disabledTools, ['view_artifact'])
    assert.deepEqual(initial.mcp.kettu.off, ['codex'])
    await assert.rejects(
      settings.applySyncedMarketplace(original, { marketplace: { skills: [] } }, () => {}),
      { code: 'conflict' },
    )
    await assert.rejects(
      settings.applySyncedMarketplace(
        settings.snapshot(),
        { mcp: { kettu: { external: { enabled: true } } } },
        () => {},
      ),
      { code: 'unexpected_field' },
    )
    const appliedCount = applied.length
    for (const origin of [
      'https://evil.invalid/demo',
      'https://user:password@github.com/example/kit',
      'https://github.com/example/kit?key=private',
    ]) {
      await assert.rejects(
        settings.applySyncedMarketplace(
          settings.snapshot(),
          { marketplace: { skills: [{ ...source, origin }, plugin] } },
          () => {},
        ),
      )
    }
    assert.equal(applied.length, appliedCount)
    assert.equal(changes.length, 1)
    unsubscribe()
    client = new LiveClient(port, (frame) => frames.push(frame), {
      settings,
      profile,
      agentsReady: async () => {},
    })
    // The settings service subscribes on the first local request.
    assert.equal(
      (await request({ action: 'releaseNotes', url: 'https://invalid.example' })).error,
      'unexpected_field',
    )
    const beforeSync = (await request({ action: 'get' })).data.revision
    assert(Number.isSafeInteger(beforeSync))
    await settings.applySyncedMarketplace(
      await settings.readTrustedSnapshot(),
      { marketplace: { disabledBuiltinSkills: ['kettu-artifacts'] } },
      () => {},
    )
    assert.equal(frames.length, 1)
    const pushed = frames.pop()
    assert.equal(pushed.token, 0)
    assert.equal(pushed.data.event, 'updated')
    assert.equal(pushed.data.marketplaceChanged, true)
    assert(pushed.data.revision > beforeSync)
    assert(!JSON.stringify(pushed).includes(source.origin))
    const check = await request({ action: 'checkExtensionUpdates' })
    assert.equal(check.data.failed, false)
    assert.equal(check.data.available, 1)
    assert.equal(check.data.review, 1)
    const [row, fromPlugin] = check.data.inventory.skills
    assert.equal(row.id, source.id)
    assert.equal(fromPlugin.id, plugin.id)
    assert.equal(fromPlugin.plugin, 'p0123456789ab')
    assert.equal(row.update, latest.slice(0, 8))
    assert.equal(row.version, first.slice(0, 8))
    assert.equal(check.data.inventory.workflows[0].id, 'workflow-demo')
    assert.equal(check.data.inventory.workflows[0].review, true)
    assert.equal(
      (await edit('enable', { id: row.id, key: row.key, enabled: true })).error,
      'unexpected_field',
    )
    assert.equal(
      (await edit('update', { key: row.key, confirmed: true, source: marker })).error,
      'unexpected_field',
    )
    assert.equal((await edit('update', { key: row.key })).error, 'operation_restricted')
    assert.equal(
      (await edit('update', { key: fromPlugin.key, confirmed: true })).error,
      'operation_restricted',
    )
    assert.equal(installs, 0)
    assert.equal((await edit('update', { key: row.key, confirmed: true })).data.changed, true)
    assert.equal((await edit('update', { key: row.key, confirmed: true })).error, 'conflict')
    assert.equal(installs, 1)
    const updated = (await reload()).marketplace.skills.find((item) => item.id === source.id)
    assert.equal(updated.version, latest)
    assert.equal(updated.on, false)
    assert.deepEqual(updated.agents, ['codex'])
    assert.equal((await edit('enable', { key: fromPlugin.key, enabled: true })).data.changed, true)
    assert.equal((await reload()).marketplace.skills.find((item) => item.id === plugin.id).on, true)
    assert.equal(
      (await edit('builtin', { name: 'kettu-browser', enabled: true })).error,
      'operation_restricted',
    )
    assert.equal(
      (await edit('builtin', { name: 'nonexistent', enabled: true })).error,
      'operation_restricted',
    )
    failApply = true
    assert.equal(
      (await edit('builtin', { name: 'kettu-artifacts', enabled: true })).error,
      'request_failed',
    )
    assert.deepEqual((await reload()).marketplace.disabledBuiltinSkills, ['kettu-artifacts'])
    assert.equal(
      (await edit('builtin', { name: 'kettu-artifacts', enabled: true })).data.changed,
      true,
    )
    assert.equal((await reload()).marketplace.disabledBuiltinSkills, undefined)
    assert.equal(
      (await edit('tool', { group: 'sessions', name: 'read_kettu_guide', enabled: false })).error,
      'operation_restricted',
    )
    assert.equal(
      (await edit('group', { group: 'plugins', enabled: false })).error,
      'invalid_request',
    )
    assert.equal(
      (await edit('tool', { group: 'artifacts', name: 'list_artifacts', enabled: false })).data
        .changed,
      true,
    )
    assert.deepEqual((await reload()).mcp.kettu.disabledGroups, ['artifacts', 'browser'])
    assert.equal(
      (await edit('tool', { group: 'artifacts', name: 'view_artifact', enabled: true })).data
        .changed,
      true,
    )
    assert.deepEqual((await reload()).mcp.kettu.disabledTools, ['list_artifacts'])
    assert.equal((await edit('preset', { preset: 'invalid-preset' })).error, 'invalid_request')
    assert.equal(
      (await edit('preset', { preset: 'full', confirmed: true })).error,
      'unexpected_field',
    )
    assert.equal((await edit('preset', { preset: 'full' })).data.changed, true)
    assert.equal((await reload()).mcp.kettu.disabledGroups, undefined)
    assert.equal((await edit('group', { group: 'artifacts', enabled: false })).data.changed, true)
    assert.equal((await request({ action: 'desktopPermissions' })).data.artifactsBuiltinMcp, false)

    // Public Kettu Marketplace skill updates follow marketplaceCatalog independently of cloud.enabled.
    await settings.applySyncedMarketplace(
      await settings.readTrustedSnapshot(),
      {
        marketplace: {
          skills: [
            (await reload()).marketplace.skills.find((item) => item.id === source.id),
            (await reload()).marketplace.skills.find((item) => item.id === plugin.id),
            communitySkill,
          ],
        },
      },
      () => {},
    )
    assert.equal(frames.length, 1)
    const catalogPush = frames.pop()
    assert.equal(catalogPush.token, 0)
    assert.equal(catalogPush.data.event, 'updated')
    assert.equal(catalogPush.data.marketplaceChanged, true)
    assert(catalogPush.data.revision > pushed.data.revision)
    const commCheck = await request({ action: 'checkExtensionUpdates' })
    const commRow = commCheck.data.inventory.skills.find((s) => s.id === communitySkill.id)
    assert.equal(commRow.update, '2.0.0')
    assert.equal(
      (
        await request({
          action: 'patch',
          patch: { cloud: { enabled: false, marketplaceCatalog: false } },
        })
      ).error,
      undefined,
    )
    assert.equal(
      (await edit('update', { key: commRow.key, confirmed: true })).error,
      'operation_restricted',
    )
    assert.equal(communityInstalls, 0)
    await request({
      action: 'patch',
      patch: { cloud: { enabled: true, marketplaceCatalog: false } },
    })
    const commCheck2 = await request({ action: 'checkExtensionUpdates' })
    const commRow2 = commCheck2.data.inventory.skills.find((s) => s.id === communitySkill.id)
    await request({
      action: 'patch',
      patch: { cloud: { enabled: false, marketplaceCatalog: true } },
    })
    assert.equal((await edit('update', { key: commRow2.key, confirmed: true })).data.changed, true)
    assert.equal(communityInstalls, 1)
    assert.equal(
      (await reload()).marketplace.skills.find((item) => item.id === communitySkill.id).version,
      '2.0.0',
    )
    const saved = JSON.parse(await readFile(file, 'utf8'))
    const local = {
      ...source,
      source: 'local',
      id: 'local:01234567-1234-1234-1234-123456789012',
      origin: join(profile, 'source', 'alpha'),
      version: null,
    }
    await writeFile(
      file,
      JSON.stringify({ ...saved, managedSkills: { skills: [local], disabledBuiltinSkills: [] } }),
    )
    assert.deepEqual(
      (await reload()).marketplace.skills.find((s) => s.id === local.id),
      local,
    )
    for (const changed of [
      { ...saved, managedSkills: { ...saved.managedSkills, order: [source.id, source.id] } },
      { ...saved, managedSkills: { ...saved.managedSkills, skills: [plugin] } },
      {
        ...saved,
        desktopPreferences: {
          ...saved.desktopPreferences,
          builtin: { external: { enabled: 'invalid' } },
        },
      },
      {
        ...saved,
        managedSkills: {
          skills: [
            {
              ...source,
              source: 'local',
              id: 'local:01234567-1234-1234-1234-123456789012',
              origin: '../unscoped-skill',
              version: null,
            },
          ],
          disabledBuiltinSkills: [],
        },
      },
    ]) {
      await writeFile(file, JSON.stringify(changed))
      await assert.rejects(reload(), { code: 'host_start_failed' })
    }
  } finally {
    await client?.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}
