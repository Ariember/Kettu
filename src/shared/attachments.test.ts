import { describe, expect, it } from 'vitest'
import {
  PROMPT_BYTES,
  THUMB_CHARS,
  THUMB_PIXEL_SIDE,
  THUMB_SIDE,
  THUMB_WEBP_FALLBACK_QUALITY,
  THUMB_WEBP_QUALITY,
  promptShare,
  sentBytes,
} from './attachments'

it('keeps the thumbnail size, character limit and WebP quality settings stable', () => {
  expect(THUMB_SIDE).toBe(224)
  expect(THUMB_PIXEL_SIDE).toBe(448)
  expect(THUMB_WEBP_QUALITY).toBe(0.9)
  expect(THUMB_WEBP_FALLBACK_QUALITY).toBe(0.82)
  expect(THUMB_CHARS).toBe(256 * 1024)
})

describe('promptShare for animated GIF attachments (#6688)', () => {
  it('counts linked animated GIFs as 0 inline prompt bytes while keeping static images base64-counted', () => {
    const sixteenMb = 16 * 1024 * 1024
    expect(sentBytes(sixteenMb)).toBeGreaterThan(PROMPT_BYTES)
    expect(
      promptShare({ type: 'image', mimeType: 'image/gif', size: sixteenMb, animated: true }),
    ).toBe(0)
    expect(promptShare({ type: 'image', mimeType: 'image/gif', size: 120_000 })).toBe(
      sentBytes(120_000),
    )
    expect(promptShare({ type: 'image', mimeType: 'image/png', size: 120_000 })).toBe(
      sentBytes(120_000),
    )
  })
})
