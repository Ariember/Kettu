// Run alone with `node native/desktop/preview/live-market-images.test.mjs`.
// Verifies MarketImages: verified data URL validation (PNG/WebP/JPEG/sanitized SVG),
// strict rejection of external URLs & SVG in icon/theme/screenshot slots & XSS SVGs,
// record/merge/clear semantics, on-demand images.get / images.batch / images.meta
// (with both `images.*` and `market.images.*` action names), ETag `ifNoneMatch`,
// batch response byte budget deferral, LRU eviction, and close().
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

// Valid 1x1 PNG
const PNG_1X1_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const PNG_1X1_URL = `data:image/png;base64,${PNG_1X1_B64}`

// Valid 1x1 white PNG (distinct bytes -> distinct ETag)
const PNG_1X1_WHITE_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAADAAEAAAAASUVORK5CYII='
const PNG_1X1_WHITE_URL = `data:image/png;base64,${PNG_1X1_WHITE_B64}`

// Minimal valid JPEG magic header bytes (SOI + APP0)
const JPEG_BYTES = Buffer.from([
  0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01,
])
const JPEG_URL = `data:image/jpeg;base64,${JPEG_BYTES.toString('base64')}`

// Minimal valid WebP RIFF header
const WEBP_BYTES = Buffer.from([
  0x52, 0x49, 0x46, 0x46, 0x14, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x20,
  0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
])
const WEBP_URL = `data:image/webp;base64,${WEBP_BYTES.toString('base64')}`

// Safe SVG for avatarPackPreviews
const SAFE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="28" fill="#4f46e5"/></svg>'
const SAFE_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(SAFE_SVG).toString('base64')}`

// Malicious SVG with script / external href
const EVIL_SVG = '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'
const EVIL_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(EVIL_SVG).toString('base64')}`

const EXTERNAL_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg"><image href="https://evil.example/x.png"/></svg>'
const EXTERNAL_SVG_URL = `data:image/svg+xml;base64,${Buffer.from(EXTERNAL_SVG).toString('base64')}`

export async function verifyLiveMarketImages({
  MarketImages,
  validateRasterDataUrl,
  validateAvatarPreviewDataUrl,
}) {
  // 1. Strict data URL validation: accepts verified raster/SVG, rejects external URLs & spoofing.
  assert.ok(validateRasterDataUrl(PNG_1X1_URL, 512 * 1024))
  assert.ok(validateRasterDataUrl(JPEG_URL, 512 * 1024))
  assert.ok(validateRasterDataUrl(WEBP_URL, 512 * 1024))
  assert.equal(validateRasterDataUrl('https://cdn.example.com/icon.png', 512 * 1024), null)
  assert.equal(validateRasterDataUrl('http://127.0.0.1/icon.png', 512 * 1024), null)
  assert.equal(validateRasterDataUrl('file:///etc/passwd', 512 * 1024), null)
  assert.equal(
    validateRasterDataUrl(SAFE_SVG_URL, 512 * 1024),
    null,
    'SVG must be rejected for plugin icons',
  )
  // Spoofed MIME (PNG bytes declared as image/jpeg)
  assert.equal(
    validateRasterDataUrl(`data:image/jpeg;base64,${PNG_1X1_B64}`, 512 * 1024),
    null,
    'mismatched magic bytes must be rejected',
  )
  // Oversized raster payload
  assert.equal(validateRasterDataUrl(PNG_1X1_URL, 10), null, 'oversized payload must be rejected')

  // Avatar preview validation: accepts PNG/WebP/sanitized SVG, rejects JPEG & unsafe SVG
  assert.ok(validateAvatarPreviewDataUrl(PNG_1X1_URL))
  assert.ok(validateAvatarPreviewDataUrl(WEBP_URL))
  assert.ok(validateAvatarPreviewDataUrl(SAFE_SVG_URL))
  assert.equal(validateAvatarPreviewDataUrl(JPEG_URL), null)
  assert.equal(validateAvatarPreviewDataUrl(EVIL_SVG_URL), null)
  assert.equal(validateAvatarPreviewDataUrl(EXTERNAL_SVG_URL), null)
  assert.equal(validateAvatarPreviewDataUrl('https://cdn.example.com/a.svg'), null)

  // 2. Record community items, installed plugin icons, themeImage, avatarPackPreviews, screenshots.
  const images = new MarketImages()

  const pluginSum = images.recordInstalledPlugin({
    id: 'p0123456789ab',
    contents: { icon: PNG_1X1_URL },
  })
  assert.deepEqual(pluginSum, {
    hasIcon: true,
    hasThemeImage: false,
    avatarPreviewCount: 0,
    avatarPreviewIds: [],
    screenshotCount: 0,
    revision: 1,
  })

  // Re-recording identical icon does not churn revision.
  const pluginSumSame = images.record('p0123456789ab', { icon: PNG_1X1_URL })
  assert.equal(pluginSumSame.revision, 1)

  // Updating icon increments revision.
  const pluginSumUpdated = images.record('p0123456789ab', { icon: PNG_1X1_WHITE_URL })
  assert.equal(pluginSumUpdated.revision, 2)

  // Community item with themeImage + screenshots merge from detail
  const themeSum = images.recordCommunityItem({
    id: 'theme12345',
    themeImage: JPEG_URL,
  })
  assert.equal(themeSum.hasThemeImage, true)
  assert.equal(themeSum.screenshotCount, 0)

  const listingMerge = images.recordCommunityListing('theme12345', {
    state: 'listed',
    screenshots: [PNG_1X1_URL, 'https://attacker.example/bad.png', WEBP_URL],
  })
  assert.equal(listingMerge.hasThemeImage, true, 'existing themeImage preserved when omitted')
  assert.equal(listingMerge.screenshotCount, 2, 'external URL screenshot stripped')

  // Avatar pack previews with sanitized SVG + PNG and rejected evil SVG
  const avatarSum = images.record('avpack0001', {
    avatarPackPreviews: {
      kitsune: {
        idle: SAFE_SVG_URL,
        working: PNG_1X1_URL,
        needs: EVIL_SVG_URL,
      },
      '../escape': {
        idle: PNG_1X1_URL,
      },
      mochi: {
        idle: WEBP_URL,
      },
    },
  })
  assert.deepEqual(avatarSum.avatarPreviewIds, ['kitsune', 'mochi'])
  assert.equal(avatarSum.avatarPreviewCount, 2)

  // 3. On-demand images.get & market.images.get + ETag ifNoneMatch
  const gotIcon = await images.handle(0, 1, {
    action: 'images.get',
    id: 'p0123456789ab',
    slot: 'icon',
  })
  assert.equal(gotIcon.action, 'images.get')
  assert.equal(gotIcon.found, true)
  assert.equal(gotIcon.notModified, false)
  assert.equal(gotIcon.mime, 'image/png')
  assert.equal(gotIcon.dataUrl, PNG_1X1_WHITE_URL)
  assert.match(gotIcon.etag, /^[0-9a-f]{16}$/)

  // Conditional fetch with matching ETag returns notModified without resending base64.
  const notMod = await images.handle(0, 2, {
    action: 'market.images.get',
    id: 'p0123456789ab',
    slot: 'icon',
    ifNoneMatch: gotIcon.etag,
  })
  assert.equal(notMod.action, 'market.images.get')
  assert.equal(notMod.found, true)
  assert.equal(notMod.notModified, true)
  assert.equal(notMod.dataUrl, null)
  assert.equal(notMod.etag, gotIcon.etag)

  // Default avatar lookup picks first avatar (`kitsune`) and `idle`, falling back from missing state.
  const gotDefaultAvatar = await images.handle(0, 3, {
    action: 'images.get',
    id: 'avpack0001',
    slot: 'avatar',
  })
  assert.equal(gotDefaultAvatar.found, true)
  assert.equal(gotDefaultAvatar.avatarId, 'kitsune')
  assert.equal(gotDefaultAvatar.state, 'idle')
  assert.equal(gotDefaultAvatar.mime, 'image/svg+xml')
  assert.equal(gotDefaultAvatar.dataUrl, SAFE_SVG_URL)

  // Missing state `needs` (evil SVG was dropped) falls back cleanly to `idle`.
  const gotFallbackState = await images.handle(0, 4, {
    action: 'images.get',
    id: 'avpack0001',
    slot: 'avatar',
    avatarId: 'kitsune',
    state: 'needs',
  })
  assert.equal(gotFallbackState.found, true)
  assert.equal(gotFallbackState.state, 'idle')
  assert.equal(gotFallbackState.dataUrl, SAFE_SVG_URL)

  // Specific avatar + state `working` returns PNG.
  const gotWorkingAvatar = await images.handle(0, 5, {
    action: 'images.get',
    id: 'avpack0001',
    slot: 'avatar',
    avatarId: 'kitsune',
    state: 'working',
  })
  assert.equal(gotWorkingAvatar.found, true)
  assert.equal(gotWorkingAvatar.state, 'working')
  assert.equal(gotWorkingAvatar.mime, 'image/png')

  // Screenshot lookup by index + clean miss
  const gotShot1 = await images.handle(0, 6, {
    action: 'images.get',
    id: 'theme12345',
    slot: 'screenshot',
    index: 1,
  })
  assert.equal(gotShot1.found, true)
  assert.equal(gotShot1.mime, 'image/webp')
  assert.equal(gotShot1.index, 1)

  const gotMiss = await images.handle(0, 7, {
    action: 'images.get',
    id: 'unknown-item',
    slot: 'icon',
  })
  assert.equal(gotMiss.found, false)
  assert.equal(gotMiss.dataUrl, null)
  assert.equal(gotMiss.etag, null)

  // 4. Batched retrieval + meta lookup
  const batch = await images.handle(0, 8, {
    action: 'images.batch',
    items: [
      { id: 'p0123456789ab', slot: 'icon' },
      { id: 'theme12345', slot: 'themeImage' },
      { id: 'avpack0001', slot: 'avatar', avatarId: 'mochi', state: 'idle' },
      { id: 'missing-id', slot: 'icon' },
    ],
  })
  assert.equal(batch.results.length, 4)
  assert.equal(batch.results[0].found, true)
  assert.equal(batch.results[1].mime, 'image/jpeg')
  assert.equal(batch.results[2].avatarId, 'mochi')
  assert.equal(batch.results[3].found, false)

  const meta = await images.handle(0, 9, {
    action: 'market.images.meta',
    ids: ['theme12345', 'avpack0001', 'missing-id'],
  })
  assert.equal(meta.metas.theme12345.hasThemeImage, true)
  assert.equal(meta.metas.theme12345.screenshotCount, 2)
  assert.deepEqual(meta.metas.avpack0001.avatarStatesById.kitsune, ['idle', 'working'])
  assert.equal(meta.metas['missing-id'].hasIcon, false)
  // Ensure meta response contains zero base64 data URLs.
  assert.equal(JSON.stringify(meta).includes('data:image/'), false)

  // 5. Explicit null clears slot; taken-down listing forgets cached images.
  const cleared = images.record('p0123456789ab', { icon: null })
  assert.equal(cleared.hasIcon, false)
  const afterClear = await images.handle(0, 10, {
    action: 'images.get',
    id: 'p0123456789ab',
    slot: 'icon',
  })
  assert.equal(afterClear.found, false)

  images.recordCommunityListing('theme12345', { state: 'taken-down' })
  const afterTakedown = await images.handle(0, 11, {
    action: 'images.get',
    id: 'theme12345',
    slot: 'themeImage',
  })
  assert.equal(afterTakedown.found, false)

  // 6. Strict input validation rejects unknown fields, path traversal, and invalid slots.
  await assert.rejects(
    () =>
      images.handle(0, 12, {
        action: 'images.get',
        id: 'avpack0001',
        slot: 'icon',
        extra: true,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      images.handle(0, 13, {
        action: 'images.get',
        id: '../etc/passwd',
        slot: 'icon',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      images.handle(0, 14, {
        action: 'images.get',
        id: 'avpack0001',
        slot: 'screenshot',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      images.handle(0, 15, {
        action: 'images.get',
        id: 'avpack0001',
        slot: 'icon',
        avatarId: 'kitsune',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // 7. Batch response byte budget defers trailing large images instead of blowing up one IPC frame.
  const largeJpegBytes = Buffer.alloc(2.5 * 1024 * 1024, 0)
  largeJpegBytes[0] = 0xff
  largeJpegBytes[1] = 0xd8
  largeJpegBytes[2] = 0xff
  largeJpegBytes[3] = 0xe0
  const largeJpegUrlA = `data:image/jpeg;base64,${largeJpegBytes.toString('base64')}`
  largeJpegBytes[4] = 0x01
  const largeJpegUrlB = `data:image/jpeg;base64,${largeJpegBytes.toString('base64')}`
  const budgeted = new MarketImages()
  budgeted.record('big-theme-1', { themeImage: largeJpegUrlA })
  budgeted.record('big-theme-2', { themeImage: largeJpegUrlB })
  const bigBatch = await budgeted.handle(0, 19, {
    action: 'images.batch',
    items: [
      { id: 'big-theme-1', slot: 'themeImage' },
      { id: 'big-theme-2', slot: 'themeImage' },
    ],
  })
  assert.equal(bigBatch.results[0].found, true)
  assert.equal(bigBatch.results[0].deferred, undefined)
  assert.equal(bigBatch.results[0].dataUrl, largeJpegUrlA)
  assert.equal(bigBatch.results[1].found, true)
  assert.equal(bigBatch.results[1].deferred, true)
  assert.equal(bigBatch.results[1].dataUrl, null)
  await budgeted.close()

  // 8. LRU eviction honors maxItems and preserves recently accessed entries.
  const lru = new MarketImages({ maxItems: 2 })
  lru.record('item-a', { icon: PNG_1X1_URL })
  lru.record('item-b', { icon: PNG_1X1_WHITE_URL })
  // Touch item-a so item-b becomes least recently used.
  const hitA = await lru.handle(0, 20, { action: 'images.get', id: 'item-a', slot: 'icon' })
  assert.equal(hitA.found, true)
  lru.record('item-c', { icon: JPEG_URL })
  assert.equal(lru.summary('item-a').hasIcon, true)
  assert.equal(lru.summary('item-b').hasIcon, false, 'LRU entry should be evicted')
  assert.equal(lru.summary('item-c').hasIcon, true)

  // 8. receive() is safe no-op and close() releases memory and rejects subsequent calls.
  images.receive({ event: 'plugins.changed' })
  await images.close()
  assert.equal(images.summary('avpack0001').avatarPreviewCount, 0)
  await assert.rejects(
    () => images.handle(0, 30, { action: 'images.get', id: 'avpack0001', slot: 'avatar' }),
    { name: 'PreviewError', code: 'request_failed' },
  )

  console.log('live-market-images: ok')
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
    const mod = await server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-images.ts'))
    await verifyLiveMarketImages({
      MarketImages: mod.MarketImages,
      validateRasterDataUrl: mod.validateRasterDataUrl,
      validateAvatarPreviewDataUrl: mod.validateAvatarPreviewDataUrl,
    })
  } finally {
    await server.close()
  }
}
