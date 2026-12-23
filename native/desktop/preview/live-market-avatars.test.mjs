// Run alone with `node native/desktop/preview/live-market-avatars.test.mjs`.
// Verifies MarketAvatars full lifecycle: state loading (installed + community + bots usage),
// cloud-off isolation, listing detail, one-click marketplace install, local folder install
// (success and Tier-1 validation problems), removal, lazy asset & previewAsset caching/dedup,
// readAvatar bundle loading, Bot application, event forwarding, strict validation, and close().
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const TINY_PNG_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const TINY_PNG_URL = `data:image/png;base64,${TINY_PNG_B64}`
const TINY_SVG_B64 = Buffer.from(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"></svg>',
).toString('base64')
const TINY_SVG_URL = `data:image/svg+xml;base64,${TINY_SVG_B64}`

export async function verifyLiveMarketAvatars({ MarketAvatars, PreviewError }) {
  const rpcCalls = []
  const emitted = []
  let cloudOn = true
  let language = 'zh-CN'
  let ctxLocale = 'en'

  const listingId = 'abcdefgh23'
  const goneListingId = 'zyxwvuts76'
  const sampleShaIdle = 'a'.repeat(64)
  const sampleShaWorking = 'b'.repeat(64)

  let installedPacks = [
    {
      id: 'kettu-origami',
      name: 'Origami Friends',
      description: 'Hand-folded Bot avatars',
      locales: { 'zh-CN': { name: '折纸伙伴', description: '手工折纸 Bot 头像' } },
      version: '1.2.0',
      license: 'MIT',
      source: {
        kind: 'marketplace',
        listingId,
        handle: 'kettu-labs',
        slug: 'kettu-origami',
        version: '1.2.0',
      },
      avatars: [
        {
          id: 'kitsune',
          name: 'Kitsune',
          locales: { 'zh-CN': '灵狐' },
          mode: 'tinted',
          defaultPalette: 'fox',
          states: {
            idle: 'assets/kitsune-idle.png',
            working: 'assets/kitsune-working.svg',
            done: 'assets/kitsune-done.png',
          },
        },
      ],
      states: ['idle', 'working', 'done'],
      modes: ['tinted'],
      installedAt: 1730000000000,
      previews: { kitsune: TINY_PNG_URL },
    },
  ]

  let bots = [
    {
      id: 'bot-1',
      name: 'Ops Fox',
      handle: 'ops-fox',
      paused: false,
      status: 'idle',
      avatar: {
        kind: 'pack',
        packId: 'kettu-origami',
        avatarId: 'kitsune',
        mode: 'tinted',
        palette: 'fox',
        file: 'avatar-idle.png',
      },
    },
    {
      id: 'bot-2',
      name: 'Review Owl',
      handle: 'review-owl',
      paused: true,
      status: 'paused',
      avatar: { kind: 'preset', preset: 'owl', palette: 'indigo' },
    },
  ]

  const communityItem = {
    id: listingId,
    handle: 'kettu-labs',
    slug: 'kettu-origami',
    name: 'Origami Friends',
    description: 'Hand-folded Bot avatars',
    locales: { 'zh-CN': { name: '折纸伙伴', description: '手工折纸 Bot 头像' } },
    kind: 'avatar-pack',
    official: true,
    version: '1.2.0',
    installs: 420,
    updatedAt: '2026-10-01T00:00:00Z',
    category: 'appearance',
    avatarPack: {
      count: 1,
      states: ['idle', 'working', 'done'],
      modes: ['tinted'],
      sample: [
        {
          id: 'kitsune',
          name: 'Kitsune',
          mode: 'tinted',
          palette: 'fox',
          states: {
            idle: {
              url: '/api/v1/marketplace/listings/abcdefgh23/assets/idle',
              type: 'image/png',
              sha256: sampleShaIdle,
            },
            working: {
              url: '/api/v1/marketplace/listings/abcdefgh23/assets/working',
              type: 'image/svg+xml',
              sha256: sampleShaWorking,
            },
          },
        },
      ],
    },
    avatarPackPreviews: {
      kitsune: { idle: TINY_PNG_URL },
    },
  }

  const newMarketListingId = 'mnopqrst45'
  const newMarketItem = {
    ...communityItem,
    id: newMarketListingId,
    handle: 'studio-pixel',
    slug: 'pixel-cats',
    name: 'Pixel Cats',
    description: 'Crisp retro cats',
    locales: undefined,
    official: false,
    version: '2.0.0',
    installs: 88,
  }

  const ctx = {
    profile: '/tmp/profile',
    locale: () => (ctxLocale === 'zh-CN' ? 'zh-CN' : 'en'),
    cloud: () => cloudOn,
    emit: (id, data) => emitted.push({ id, data }),
    port: {
      async request(method, params) {
        rpcCalls.push({ method, params })
        switch (method) {
          case 'avatarPacks.list':
            return { packs: structuredClone(installedPacks) }
          case 'bots.list':
            return { bots: structuredClone(bots) }
          case 'market.community':
            return {
              signedIn: true,
              items: [structuredClone(communityItem), structuredClone(newMarketItem)],
              next: null,
              yours: [],
              error: null,
            }
          case 'market.communityListing':
            if (params.id === goneListingId) {
              return { state: 'gone' }
            }
            return {
              state: 'listed',
              listing: {
                ...structuredClone(newMarketItem),
                about: 'Five expression states per cat.',
              },
              server: null,
              bundle: null,
              avatarPackPreviews: { kitsune: { idle: TINY_PNG_URL } },
            }
          case 'avatarPacks.installMarketplace': {
            const pack = {
              id: 'pixel-cats',
              name: 'Pixel Cats',
              description: 'Crisp retro cats',
              version: '2.0.0',
              license: 'CC0-1.0',
              source: {
                kind: 'marketplace',
                listingId: params.id,
                handle: 'studio-pixel',
                slug: 'pixel-cats',
                version: '2.0.0',
              },
              avatars: [
                {
                  id: 'mochi',
                  name: 'Mochi',
                  mode: 'fullBleed',
                  states: { idle: 'assets/mochi-idle.png', working: 'assets/mochi-work.png' },
                },
              ],
              states: ['idle', 'working'],
              modes: ['fullBleed'],
              installedAt: 1730000100000,
              previews: { mochi: TINY_PNG_URL },
            }
            installedPacks = [pack, ...installedPacks.filter((p) => p.id !== pack.id)]
            return { pack }
          }
          case 'avatarPacks.installFolder': {
            if (params.path.includes('broken')) {
              return {
                ok: false,
                problems: [
                  { path: 'avatars.json', message: 'avatars.json needs a `name`.' },
                  { path: 'assets/bad.png', message: 'Avatar image must be square (got 128x64).' },
                ],
              }
            }
            const localPack = {
              id: 'local-doodles',
              name: 'Local Doodles',
              description: 'Sketch avatars',
              version: '1.0.0',
              source: { kind: 'local', path: params.path },
              avatars: [
                {
                  id: 'ink',
                  name: 'Ink',
                  mode: 'tinted',
                  defaultPalette: 'slate',
                  states: { idle: 'assets/ink-idle.svg' },
                },
              ],
              states: ['idle'],
              modes: ['tinted'],
              installedAt: 1730000200000,
              previews: { ink: TINY_SVG_URL },
            }
            installedPacks = [localPack, ...installedPacks.filter((p) => p.id !== localPack.id)]
            return { ok: true, pack: localPack }
          }
          case 'avatarPacks.remove':
            installedPacks = installedPacks.filter((p) => p.id !== params.id)
            return undefined
          case 'avatarPacks.asset':
            if (params.path === 'assets/kitsune-working.svg') return { dataUrl: TINY_SVG_URL }
            if (params.path === 'assets/evil.png') return { dataUrl: 'https://evil.example/a.png' }
            return { dataUrl: TINY_PNG_URL }
          case 'avatarPacks.readAvatar':
            if (params.avatarId === 'missing') return null
            return {
              bundle: {
                mode: 'tinted',
                defaultPalette: 'fox',
                files: {
                  idle: { mime: 'image/png', dataBase64: TINY_PNG_B64 },
                  working: { mime: 'image/svg+xml', dataBase64: TINY_SVG_B64 },
                },
              },
            }
          case 'avatarPacks.previewAsset':
            return { dataUrl: TINY_SVG_URL }
          case 'bots.applyPackAvatar': {
            const target = bots.find((b) => b.id === params.botId)
            if (!target) {
              const err = new Error('Bot not found')
              err.code = 'not_found'
              throw err
            }
            target.avatar = {
              kind: 'pack',
              packId: params.packId,
              avatarId: params.avatarId,
              mode: 'tinted',
              ...(params.palette ? { palette: params.palette } : {}),
              file: 'avatar-idle.png',
            }
            return structuredClone(target)
          }
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const settings = {
    snapshot: () => ({ general: { language } }),
  }

  const service = new MarketAvatars(ctx, settings)

  // 1. State loads localized installed packs, community packs, and real Bot usage counts
  const state = await service.handle(1, 1, { action: 'avatars.state' })
  assert.equal(state.action, 'avatars.state')
  assert.equal(state.cloudOff, false)
  assert.equal(state.signedIn, true)
  assert.equal(state.installed.length, 1)
  assert.equal(state.installed[0].name, '折纸伙伴')
  assert.equal(state.installed[0].official, true)
  assert.equal(state.installed[0].usedCount, 1)
  assert.equal(state.installed[0].avatars[0].name, '灵狐')
  assert.equal(state.installed[0].avatars[0].idlePreview, TINY_PNG_URL)
  assert.equal(state.community.length, 2)
  assert.equal(state.community[0].installedPackId, 'kettu-origami')
  assert.equal(state.community[1].installedPackId, null)
  assert.equal(state.bots.length, 2)

  // 1b. Settings general.language overrides locale and 'system' falls back to ctx.locale()
  language = 'en'
  const enState = await service.handle(1, 101, { action: 'avatars.state' })
  assert.equal(enState.installed[0].name, 'Origami Friends')
  assert.equal(enState.installed[0].avatars[0].name, 'Kitsune')

  language = 'system'
  ctxLocale = 'zh-CN'
  const sysState = await service.handle(1, 102, { action: 'avatars.state' })
  assert.equal(sysState.installed[0].name, '折纸伙伴')
  language = 'zh-CN'

  // 2. Listing detail (listed and gone)
  const detail = await service.handle(1, 2, { action: 'avatars.detail', id: newMarketListingId })
  assert.equal(detail.detail.state, 'listed')
  assert.equal(detail.detail.about, 'Five expression states per cat.')
  const gone = await service.handle(1, 3, { action: 'avatars.detail', id: goneListingId })
  assert.equal(gone.detail.state, 'gone')

  // 3. One-click marketplace install
  const installedMarket = await service.handle(1, 4, {
    action: 'avatars.installMarketplace',
    id: newMarketListingId,
  })
  assert.equal(installedMarket.pack.id, 'pixel-cats')
  assert.equal(installedMarket.pack.sourceKind, 'marketplace')
  assert.equal(emitted.at(-1)?.data?.event, 'avatarsChanged')
  assert.equal(emitted.at(-1)?.data?.reason, 'install')

  // 4. Local folder install: validation problems surfaced honestly + valid folder succeeds
  const brokenPath = path.resolve('/tmp/broken-pack')
  const broken = await service.handle(1, 5, { action: 'avatars.installFolder', path: brokenPath })
  assert.equal(broken.ok, false)
  assert.equal(broken.problems.length, 2)
  assert.equal(broken.problems[0].path, 'avatars.json')

  const goodPath = path.resolve('/tmp/good-pack')
  const good = await service.handle(1, 6, { action: 'avatars.installFolder', path: goodPath })
  assert.equal(good.ok, true)
  assert.equal(good.pack.id, 'local-doodles')
  assert.equal(good.pack.sourceKind, 'local')

  // Reject relative, UNC, NT device, or bidi-control paths; accept cross-OS remote absolute paths
  for (const badPath of [
    'relative/pack',
    '//server/share/pack',
    '\\\\server\\share\\pack',
    '\\??\\C:\\pack',
    '/srv/pack/\u202eevil',
  ]) {
    await assert.rejects(
      () => service.handle(1, 7, { action: 'avatars.installFolder', path: badPath }),
      (err) => err instanceof PreviewError && err.code === 'invalid_request',
    )
  }
  const remotePosix = await service.handle(1, 70, {
    action: 'avatars.installFolder',
    path: '/srv/remote-avatars/good-pack',
  })
  assert.equal(remotePosix.ok, true)
  const remoteWin = await service.handle(1, 71, {
    action: 'avatars.installFolder',
    path: 'C:\\Users\\alice\\avatars\\good-pack',
  })
  assert.equal(remoteWin.ok, true)

  // 5. Lazy asset loading: caches, deduplicates, rejects traversal & unsafe data URLs
  const beforeAssetCalls = rpcCalls.filter((c) => c.method === 'avatarPacks.asset').length
  const [a1, a2] = await Promise.all([
    service.handle(1, 8, {
      action: 'avatars.asset',
      packId: 'kettu-origami',
      path: 'assets/kitsune-working.svg',
    }),
    service.handle(1, 9, {
      action: 'avatars.asset',
      packId: 'kettu-origami',
      path: 'assets/kitsune-working.svg',
    }),
  ])
  assert.equal(a1.dataUrl, TINY_SVG_URL)
  assert.equal(a2.dataUrl, TINY_SVG_URL)
  const afterAssetCalls = rpcCalls.filter((c) => c.method === 'avatarPacks.asset').length
  assert.equal(afterAssetCalls - beforeAssetCalls, 1, 'concurrent asset fetches should dedup')

  // Unsafe non-data URL returned by host must be stripped to null
  const evilAsset = await service.handle(1, 10, {
    action: 'avatars.asset',
    packId: 'kettu-origami',
    path: 'assets/evil.png',
  })
  assert.equal(evilAsset.dataUrl, null)

  await assert.rejects(
    () =>
      service.handle(1, 11, {
        action: 'avatars.asset',
        packId: 'kettu-origami',
        path: '../secrets.txt',
      }),
    (err) => err instanceof PreviewError && err.code === 'invalid_request',
  )

  // 6. readAvatar returns real bundle and state previews
  const bundleRes = await service.handle(1, 12, {
    action: 'avatars.readAvatar',
    packId: 'kettu-origami',
    avatarId: 'kitsune',
  })
  assert.equal(bundleRes.bundle.mode, 'tinted')
  assert.equal(bundleRes.previews.idle, TINY_PNG_URL)
  assert.equal(bundleRes.previews.working, TINY_SVG_URL)

  const missingBundle = await service.handle(1, 13, {
    action: 'avatars.readAvatar',
    packId: 'kettu-origami',
    avatarId: 'missing',
  })
  assert.equal(missingBundle.bundle, null)
  assert.deepEqual(missingBundle.previews, {})

  // 7. previewAsset caches by sha256 and respects cloud-off
  const previewAsset = {
    url: '/api/v1/marketplace/listings/abcdefgh23/assets/working',
    type: 'image/svg+xml',
    sha256: sampleShaWorking,
  }
  const p1 = await service.handle(1, 14, { action: 'avatars.previewAsset', asset: previewAsset })
  const p2 = await service.handle(1, 15, { action: 'avatars.previewAsset', asset: previewAsset })
  assert.equal(p1.dataUrl, TINY_SVG_URL)
  assert.equal(p2.dataUrl, TINY_SVG_URL)
  assert.equal(
    rpcCalls.filter((c) => c.method === 'avatarPacks.previewAsset').length,
    1,
    'previewAsset should cache by sha256',
  )

  // 8. Apply pack avatar to a Bot updates bot and emits avatarsChanged
  const applied = await service.handle(1, 16, {
    action: 'avatars.applyToBot',
    botId: 'bot-2',
    packId: 'kettu-origami',
    avatarId: 'kitsune',
    palette: 'cyan',
  })
  assert.equal(applied.bot.id, 'bot-2')
  assert.equal(applied.bot.avatarKind, 'pack')
  assert.equal(applied.bot.avatarPackId, 'kettu-origami')
  assert.equal(applied.bot.avatarPalette, 'cyan')

  // 8b. Host error codes map to typed SafeErrorCode via PreviewError
  await assert.rejects(
    () =>
      service.handle(1, 160, {
        action: 'avatars.applyToBot',
        botId: 'missing-bot',
        packId: 'kettu-origami',
        avatarId: 'kitsune',
      }),
    (err) => err instanceof PreviewError && err.code === 'not_found',
  )

  // 9. Remove pack evicts asset cache and succeeds without extra confirmation
  const removed = await service.handle(1, 17, { action: 'avatars.remove', id: 'pixel-cats' })
  assert.equal(removed.id, 'pixel-cats')
  assert.equal(
    installedPacks.some((p) => p.id === 'pixel-cats'),
    false,
  )

  // 10. Cloud-off disables remote marketplace calls but keeps local installed packs working
  cloudOn = false
  const offlineState = await service.handle(1, 18, { action: 'avatars.state' })
  assert.equal(offlineState.cloudOff, true)
  assert.deepEqual(offlineState.community, [])
  assert.ok(offlineState.installed.length >= 1)

  await assert.rejects(
    () => service.handle(1, 19, { action: 'avatars.installMarketplace', id: newMarketListingId }),
    (err) => err instanceof PreviewError && err.code === 'operation_restricted',
  )
  await assert.rejects(
    () => service.handle(1, 20, { action: 'avatars.detail', id: newMarketListingId }),
    (err) => err instanceof PreviewError && err.code === 'operation_restricted',
  )
  await assert.rejects(
    () => service.handle(1, 21, { action: 'avatars.previewAsset', asset: previewAsset }),
    (err) => err instanceof PreviewError && err.code === 'operation_restricted',
  )

  // 11. Reject extra unknown keys and non-avatars actions
  await assert.rejects(
    () => service.handle(1, 22, { action: 'avatars.state', extra: true }),
    (err) => err instanceof PreviewError && err.code === 'invalid_request',
  )
  await assert.rejects(
    () => service.handle(1, 23, { action: 'skills.state' }),
    (err) => err instanceof PreviewError && err.code === 'invalid_request',
  )

  // 12. receive forwards bot.changed/bot.removed as coalesced avatarsChanged
  const emittedBefore = emitted.length
  service.receive({ type: 'bot.removed', botId: 'bot-2' })
  // Immediately firing another within coalesce window does not duplicate
  service.receive({ type: 'bot.removed', botId: 'bot-1' })
  assert.equal(emitted.length, emittedBefore + 1)
  assert.equal(emitted.at(-1)?.data?.reason, 'bots')

  // 13. close rejects subsequent requests
  await service.close()
  await assert.rejects(
    () => service.handle(1, 24, { action: 'avatars.state' }),
    (err) => err instanceof PreviewError && err.code === 'request_failed',
  )

  console.log('Live Market Avatars checks passed.')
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
    const [avatarsMod, protoMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-avatars.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'protocol.ts')),
    ])
    await verifyLiveMarketAvatars({
      MarketAvatars: avatarsMod.MarketAvatars,
      PreviewError: protoMod.PreviewError,
    })
  } finally {
    await server.close()
  }
}
