import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import path from 'node:path'

const TINY_PNG_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const TINY_PNG_URL = `data:image/png;base64,${TINY_PNG_B64}`

const SAFE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128"><circle cx="64" cy="64" r="48" fill="currentColor"/></svg>'
const SAFE_SVG_B64 = Buffer.from(SAFE_SVG, 'utf8').toString('base64')
const SAFE_SVG_URL = `data:image/svg+xml;base64,${SAFE_SVG_B64}`

const WORKING_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128"><rect x="16" y="16" width="96" height="96" rx="16" fill="#ff9900"/></svg>'
const WORKING_SVG_B64 = Buffer.from(WORKING_SVG, 'utf8').toString('base64')
const WORKING_SVG_URL = `data:image/svg+xml;base64,${WORKING_SVG_B64}`

const SCRIPT_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(
  '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>',
  'utf8',
).toString('base64')}`

const HANDLER_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(
  '<svg xmlns="http://www.w3.org/2000/svg"><rect onload="alert(1)" width="10" height="10"/></svg>',
  'utf8',
).toString('base64')}`

const FOREIGN_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(
  '<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><body>hi</body></foreignObject></svg>',
  'utf8',
).toString('base64')}`

const EXTERNAL_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(
  '<svg xmlns="http://www.w3.org/2000/svg"><image href="https://evil.example/a.png"/></svg>',
  'utf8',
).toString('base64')}`

async function verifyLiveBotAvatar({
  LiveBotAvatarService,
  sanitizeAvatarDataUrl,
  projectBotAvatar,
  parseAvatarCrop,
  resolveBotAvatarFile,
  isBotAvatarAction,
  PortRequestError,
}) {
  assert.equal(isBotAvatarAction('readAvatar'), true)
  assert.equal(isBotAvatarAction('applyPackAvatar'), true)
  assert.equal(isBotAvatarAction('uploadAvatar'), true)
  assert.equal(isBotAvatarAction('listAvatarPacks'), true)
  assert.equal(isBotAvatarAction('readAvatarBundle'), true)
  assert.equal(isBotAvatarAction('deleteBot'), false)

  // 1. sanitizeAvatarDataUrl accepts raster + safe SVG and rejects dangerous SVGs.
  assert.equal(sanitizeAvatarDataUrl(TINY_PNG_URL), TINY_PNG_URL)
  assert.equal(sanitizeAvatarDataUrl(SAFE_SVG_URL), SAFE_SVG_URL)
  assert.equal(sanitizeAvatarDataUrl(SCRIPT_SVG_URL), null)
  assert.equal(sanitizeAvatarDataUrl(HANDLER_SVG_URL), null)
  assert.equal(sanitizeAvatarDataUrl(FOREIGN_SVG_URL), null)
  assert.equal(sanitizeAvatarDataUrl(EXTERNAL_SVG_URL), null)
  assert.equal(sanitizeAvatarDataUrl('https://evil.example/a.png'), null)

  // 2. projectBotAvatar preserves 5-state pack metadata and image crop.
  const packProjected = projectBotAvatar(
    {
      kind: 'pack',
      packId: 'linecraft',
      avatarId: 'fox-hero',
      mode: 'tinted',
      palette: 'amber',
      file: 'avatar-idle.svg',
      stateFiles: {
        idle: 'avatar-idle.svg',
        working: 'avatar-working.svg',
        needs: 'avatar-needs.svg',
      },
    },
    'Scout',
  )
  assert.equal(packProjected.kind, 'pack')
  assert.equal(packProjected.mode, 'tinted')
  assert.deepEqual(packProjected.states, ['idle', 'working', 'needs'])
  assert.equal(JSON.stringify(packProjected).includes('avatar-idle.svg'), false)
  assert.equal(JSON.stringify(packProjected).includes('avatar-working.svg'), false)

  const imgProjected = projectBotAvatar(
    {
      kind: 'image',
      file: 'avatar.png',
      crop: { x: 12, y: -8, scale: 1.5 },
    },
    'Scout',
  )
  assert.deepEqual(imgProjected.crop, { x: 12, y: -8, scale: 1.5 })
  assert.deepEqual(parseAvatarCrop({ x: -20, y: 15, scale: 2 }), { x: -20, y: 15, scale: 2 })
  assert.throws(
    () => parseAvatarCrop({ x: 0, y: 0, scale: 9 }),
    (e) => e?.code === 'invalid_request',
  )

  // 3. resolveBotAvatarFile maps states and blocks arbitrary unallowlisted filenames.
  const botAvatarSpec = {
    kind: 'pack',
    packId: 'linecraft',
    avatarId: 'fox-hero',
    mode: 'tinted',
    palette: 'amber',
    file: 'avatar-idle.svg',
    stateFiles: {
      idle: 'avatar-idle.svg',
      working: 'avatar-working.svg',
      done: 'avatar-done.svg',
    },
  }
  assert.equal(resolveBotAvatarFile(botAvatarSpec, { state: 'working' }), 'avatar-working.svg')
  assert.equal(resolveBotAvatarFile(botAvatarSpec, { state: 'paused' }), 'avatar-idle.svg')
  assert.equal(resolveBotAvatarFile(botAvatarSpec, { file: 'avatar-done.svg' }), 'avatar-done.svg')
  assert.throws(
    () => resolveBotAvatarFile(botAvatarSpec, { file: 'secret.txt' }),
    (e) => e?.code === 'invalid_request',
  )

  // 4. Full service tests: 5-state SVG readAvatar, uploadAvatar with crop, cross-host pack bundle transfer.
  const remoteCalls = []
  const localCalls = []

  const rawBot = {
    id: 'bot-1',
    name: 'Scout',
    avatar: botAvatarSpec,
  }

  const localPack = {
    id: 'local-svg-pack',
    name: 'Local SVG Pack',
    description: 'Vector bots',
    version: '1.0.0',
    source: { kind: 'local' },
    avatars: [
      {
        id: 'vector-fox',
        name: 'Vector Fox',
        locales: { 'zh-CN': '矢量小狐' },
        mode: 'tinted',
        defaultPalette: 'cyan',
        states: {
          idle: 'assets/fox-idle.svg',
          working: 'assets/fox-working.svg',
        },
      },
    ],
    states: ['idle', 'working'],
    modes: ['tinted'],
    installedAt: 1,
    previews: { 'vector-fox': SAFE_SVG_URL },
  }

  const remotePack = {
    id: 'remote-pack',
    name: 'Remote Pack',
    description: 'On remote host',
    version: '1.0.0',
    source: { kind: 'local' },
    avatars: [
      {
        id: 'cloud-bot',
        name: 'Cloud Bot',
        mode: 'fullBleed',
        states: { idle: 'assets/cloud.png' },
      },
    ],
    states: ['idle'],
    modes: ['fullBleed'],
    installedAt: 1,
    previews: { 'cloud-bot': TINY_PNG_URL },
  }

  const localBundle = {
    mode: 'tinted',
    defaultPalette: 'cyan',
    files: {
      idle: { mime: 'image/svg+xml', dataBase64: SAFE_SVG_B64 },
      working: { mime: 'image/svg+xml', dataBase64: WORKING_SVG_B64 },
    },
  }

  let legacyLocalHost = false

  const remotePort = {
    async request(method, params) {
      remoteCalls.push([method, params])
      if (method === 'bots.readAvatar') {
        if (params.file === 'avatar-working.svg') return { dataUrl: WORKING_SVG_URL }
        return { dataUrl: SAFE_SVG_URL }
      }
      if (method === 'bots.uploadAvatar') {
        return {
          ...rawBot,
          avatar: {
            kind: 'image',
            file: 'avatar.png',
            ...(params.crop ? { crop: params.crop } : {}),
          },
        }
      }
      if (method === 'avatarPacks.list') {
        return { packs: [remotePack] }
      }
      if (method === 'bots.applyPackAvatar') {
        if (params.packId === 'local-svg-pack' && !params.bundle) {
          throw new PortRequestError({
            code: 'not_found',
            message: 'Avatar local-svg-pack/vector-fox not found',
          })
        }
        return {
          ...rawBot,
          avatar: {
            kind: 'pack',
            packId: params.packId,
            avatarId: params.avatarId,
            mode: params.bundle?.mode ?? 'fullBleed',
            palette: params.palette ?? params.bundle?.defaultPalette,
            file: 'avatar-idle.svg',
            stateFiles: { idle: 'avatar-idle.svg', working: 'avatar-working.svg' },
          },
        }
      }
      throw new Error(`Unexpected remote method: ${method}`)
    },
  }

  const localPort = {
    async request(method, params) {
      localCalls.push([method, params])
      if (method === 'avatarPacks.list') {
        return { packs: [localPack] }
      }
      if (method === 'avatarPacks.readAvatar') {
        if (legacyLocalHost) {
          throw new PortRequestError({
            code: 'unknown_method',
            message: 'Unknown method avatarPacks.readAvatar',
          })
        }
        return { bundle: localBundle }
      }
      if (method === 'avatarPacks.asset') {
        if (params.path === 'assets/fox-idle.svg') return { dataUrl: SAFE_SVG_URL }
        if (params.path === 'assets/fox-working.svg') return { dataUrl: WORKING_SVG_URL }
        return null
      }
      throw new Error(`Unexpected local method: ${method}`)
    },
  }

  const svc = new LiveBotAvatarService({
    port: remotePort,
    localPort,
    targetHostId: 'host-remote-1',
    locale: () => 'zh-CN',
    ensureBot: async () => rawBot,
    trackBot: (b) => ({ id: b.id, avatar: projectBotAvatar(b.avatar, b.name) }),
  })

  // 4a. readAvatar passes state file & preserves sanitized SVG data URL.
  remoteCalls.length = 0
  const workingRead = await svc.handle({
    action: 'readAvatar',
    botId: 'bot-1',
    state: 'working',
  })
  assert.equal(workingRead.state, 'working')
  assert.equal(workingRead.dataUrl, WORKING_SVG_URL)
  assert.equal(JSON.stringify(workingRead).includes('avatar-working.svg'), false)
  assert.deepEqual(remoteCalls[0], [
    'bots.readAvatar',
    { botId: 'bot-1', file: 'avatar-working.svg' },
  ])

  // 4b. listAvatarPacks merges remote + local packs and keeps SVG previews.
  const packsRes = await svc.handle({ action: 'listAvatarPacks' })
  assert.equal(packsRes.packs.length, 2)
  assert.equal(packsRes.packs[0].id, 'remote-pack')
  assert.equal(packsRes.packs[0].sourceHostId, 'host-remote-1')
  assert.equal(packsRes.packs[1].id, 'local-svg-pack')
  assert.equal(packsRes.packs[1].sourceHostId, null)
  assert.equal(packsRes.packs[1].avatars[0].name, '矢量小狐')
  assert.equal(packsRes.packs[1].avatars[0].previewDataUrl, SAFE_SVG_URL)
  assert.deepEqual(packsRes.packs[1].avatars[0].states, ['idle', 'working'])

  // 4c. applyPackAvatar transfers validated bundle across hosts when sourceHostId is local (null).
  remoteCalls.length = 0
  localCalls.length = 0
  const appliedCross = await svc.handle({
    action: 'applyPackAvatar',
    botId: 'bot-1',
    packId: 'local-svg-pack',
    avatarId: 'vector-fox',
    palette: 'indigo',
    sourceHostId: null,
  })
  assert.equal(appliedCross.bot.avatar.packId, 'local-svg-pack')
  assert.equal(localCalls[0][0], 'avatarPacks.readAvatar')
  assert.equal(remoteCalls[0][0], 'bots.applyPackAvatar')
  assert.equal(remoteCalls[0][1].bundle.files.working.mime, 'image/svg+xml')

  // 4d. applyPackAvatar falls back to local bundle automatically when sourceHostId omitted & remote returns not_found,
  //     even when local source host only exposes legacy avatarPacks.list + avatarPacks.asset.
  legacyLocalHost = true
  remoteCalls.length = 0
  localCalls.length = 0
  const appliedLegacy = await svc.handle({
    action: 'applyPackAvatar',
    botId: 'bot-1',
    packId: 'local-svg-pack',
    avatarId: 'vector-fox',
  })
  assert.equal(appliedLegacy.bot.avatar.packId, 'local-svg-pack')
  assert.equal(remoteCalls.length, 2, 'tries target host first, then retries with local bundle')
  assert.equal(
    localCalls.some(([m]) => m === 'avatarPacks.asset'),
    true,
  )
  legacyLocalHost = false

  // 4e. applyPackAvatar accepts explicit validated bundle and rejects dangerous SVG bundle.
  remoteCalls.length = 0
  const appliedDirect = await svc.handle({
    action: 'applyPackAvatar',
    botId: 'bot-1',
    packId: 'local-svg-pack',
    avatarId: 'vector-fox',
    bundle: localBundle,
  })
  assert.equal(appliedDirect.bot.avatar.packId, 'local-svg-pack')
  assert.equal(remoteCalls.length, 1)
  await assert.rejects(
    () =>
      svc.handle({
        action: 'applyPackAvatar',
        botId: 'bot-1',
        packId: 'local-svg-pack',
        avatarId: 'vector-fox',
        bundle: {
          mode: 'tinted',
          files: {
            idle: {
              mime: 'image/svg+xml',
              dataBase64: Buffer.from('<svg><script>x()</script></svg>', 'utf8').toString('base64'),
            },
          },
        },
      }),
    (e) => e?.code === 'invalid_request',
  )

  // 4f. uploadAvatar forwards crop cleanly and rejects invalid crop.
  remoteCalls.length = 0
  const uploaded = await svc.handle({
    action: 'uploadAvatar',
    botId: 'bot-1',
    mimeType: 'image/png',
    dataBase64: TINY_PNG_B64,
    crop: { x: 10, y: -5, scale: 1.4 },
  })
  assert.deepEqual(uploaded.bot.avatar.crop, { x: 10, y: -5, scale: 1.4 })
  assert.deepEqual(remoteCalls[0][1].crop, { x: 10, y: -5, scale: 1.4 })
  await assert.rejects(
    () =>
      svc.handle({
        action: 'uploadAvatar',
        botId: 'bot-1',
        mimeType: 'image/png',
        dataBase64: TINY_PNG_B64,
        crop: { x: 250, y: 0, scale: 1 },
      }),
    (e) => e?.code === 'invalid_request',
  )

  // 4g. readAvatarBundle fetches validated bundle from local host.
  const bundleRes = await svc.handle({
    action: 'readAvatarBundle',
    packId: 'local-svg-pack',
    avatarId: 'vector-fox',
    sourceHostId: null,
  })
  assert.equal(bundleRes.bundle?.mode, 'tinted')
  assert.equal(bundleRes.bundle?.files.idle.mime, 'image/svg+xml')
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [{ module: mod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-bot-avatar.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), {
      resolve,
      logLevel: 'silent',
    }),
  ])
  await verifyLiveBotAvatar({
    LiveBotAvatarService: mod.LiveBotAvatarService,
    sanitizeAvatarDataUrl: mod.sanitizeAvatarDataUrl,
    projectBotAvatar: mod.projectBotAvatar,
    parseAvatarCrop: mod.parseAvatarCrop,
    resolveBotAvatarFile: mod.resolveBotAvatarFile,
    isBotAvatarAction: mod.isBotAvatarAction,
    PortRequestError: rpcMod.PortRequestError,
  })
  console.log('Live bot avatar checks passed.')
}
