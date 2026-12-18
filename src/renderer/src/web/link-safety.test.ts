import { describe, expect, it } from 'vitest'
import { addressText, parseHttpUrl } from '@renderer/lib/web-address'
import {
  asksBeforeOpening,
  forgetSite,
  linkHost,
  linkSite,
  rememberSite,
} from '@renderer/features/session/link-open'

describe('web link confirmation', () => {
  it('always asks about user information and shows the actual host', () => {
    const url = 'https://other.example@docs.example.org:8443/guide'
    const alwaysOpenIn = rememberSite({}, 'example.org', 'browser')
    expect(asksBeforeOpening(url, { confirmLinks: false, alwaysOpenIn })).toBe(true)
    expect(asksBeforeOpening(url, { confirmLinks: true, alwaysOpenIn })).toBe(true)
    expect(linkHost(url)).toEqual({ prefix: 'docs.', domain: 'example.org', port: ':8443' })
    expect(addressText(url)).toBe('docs.example.org:8443/guide')
  })

  it.each(['browser', 'session'] as const)(
    'honors sites previously remembered for %s',
    (choice) => {
      const url = 'https://docs.example.org/guide'
      const alwaysOpenIn = rememberSite({}, 'example.org', choice)
      expect(asksBeforeOpening(url, { confirmLinks: true, alwaysOpenIn })).toBe(false)
      expect(
        asksBeforeOpening('https://example.org.other.net', { confirmLinks: true, alwaysOpenIn }),
      ).toBe(true)
      expect(
        asksBeforeOpening(url, {
          confirmLinks: true,
          alwaysOpenIn: forgetSite(alwaysOpenIn, 'example.org'),
        }),
      ).toBe(true)
    },
  )

  it('applies the same confirmation setting to loopback addresses', () => {
    const url = 'http://localhost:3000'
    expect(asksBeforeOpening(url, { confirmLinks: true, alwaysOpenIn: {} })).toBe(true)
    expect(asksBeforeOpening(url, { confirmLinks: false, alwaysOpenIn: {} })).toBe(false)
  })

  it.each(['javascript:void(0)', 'file:///example.txt', '/relative'])('rejects %s', (url) => {
    expect(parseHttpUrl(url)).toBeNull()
    expect(linkSite(url)).toBeNull()
  })
})
