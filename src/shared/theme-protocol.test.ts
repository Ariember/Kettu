import { expect, it } from 'vitest'
import { themeAssetMimeType } from './theme-protocol'

it('enforces strict MIME allowlist and excludes JSON by default', () => {
  expect(themeAssetMimeType('assets/bg.png')).toBe('image/png')
  expect(themeAssetMimeType('assets/icon.svg')).toBe('image/svg+xml')
  expect(themeAssetMimeType('assets/loop.mp4')).toBe('video/mp4')
  expect(themeAssetMimeType('assets/font.woff2')).toBe('font/woff2')
  expect(themeAssetMimeType('assets/chime.wav')).toBe('audio/wav')
  expect(themeAssetMimeType('assets/code.json')).toBeNull()
  expect(themeAssetMimeType('assets/code.json', { allowCode: true })).toBe('application/json')
  expect(themeAssetMimeType('assets/evil.html')).toBeNull()
  expect(themeAssetMimeType('assets/evil.js')).toBeNull()
})
