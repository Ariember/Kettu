import { describe, expect, it } from 'vitest'
import type { ComponentId } from './theme-components/catalog'
import {
  DEFAULT_THEME_MIX,
  isComponentPack,
  readThemeMix,
  resolveMixOwner,
  themeChoice,
} from './theme-mix'
import { BUILTIN_THEME_ID, type InstalledTheme } from './themes'

describe('theme-mix', () => {
  it('defaults every mix slot to follow theme and app/tray icons to opt-in false', () => {
    expect(readThemeMix(null)).toEqual(DEFAULT_THEME_MIX)
    expect(readThemeMix({})).toEqual(DEFAULT_THEME_MIX)
    expect(readThemeMix({ themeMix: { backgrounds: 'paper-serif', appIcon: true } })).toEqual({
      backgrounds: 'paper-serif',
      fileIcons: 'theme',
      sounds: 'theme',
      code: 'theme',
      appIcon: true,
      trayIcon: false,
      components: {},
    })
  })

  it('accepts a mix override only for a known component and a valid theme id', () => {
    const mix = readThemeMix({
      themeComponents: { 'composer.foot': 'gauges', 'thread.plan': '../escape', other: 7 },
    })
    expect(mix.components).toEqual({ 'composer.foot': 'gauges' })
  })

  it('uses only the working parts of a component pack and leaves the colors', () => {
    const theme = { kettuTheme: 2, name: 'Dials', author: 'Demo', version: '1.0.0' } as const
    const pack: InstalledTheme = {
      id: 'dials',
      theme,
      ignored: [],
      components: ['composer.foot', 'sidebar.session'] as string[] as ComponentId[],
      componentProblems: [
        { file: 'components/sidebar.session.html', line: 2, code: 'unknown-field', detail: 'x' },
      ],
    }
    const paper: InstalledTheme = {
      ...pack,
      id: 'paper',
      theme: { ...theme, light: { colors: {} } },
    }
    expect([pack, paper].map(isComponentPack)).toEqual([true, false])
    expect(themeChoice('paper', [pack, paper], {})).toEqual({ colorTheme: 'paper' })
    const picks = { 'sidebar.nav': 'paper', 'composer.foot': 'dials' }
    expect(themeChoice('dials', [pack, paper], { 'sidebar.nav': 'paper' })).toEqual({
      themeComponents: picks,
    })
  })

  it('resolves mix theme ids cleanly and falls back when a mixed theme is uninstalled', () => {
    const installed = ['frosted-glass', 'paper-serif']
    expect(resolveMixOwner('frosted-glass', 'theme', installed).id).toBe('frosted-glass')
    expect(resolveMixOwner('frosted-glass', 'builtin', installed).id).toBe(BUILTIN_THEME_ID)
    expect(resolveMixOwner('frosted-glass', 'paper-serif', installed).id).toBe('paper-serif')
    expect(resolveMixOwner('frosted-glass', 'removed-theme', installed).id).toBe('frosted-glass')
  })

  it('distinguishes choosing the built-in theme from forcing its untweaked defaults', () => {
    expect(resolveMixOwner('frosted-glass', 'builtin', ['frosted-glass'])).toEqual({
      id: BUILTIN_THEME_ID,
      useTweaks: false,
    })
    expect(resolveMixOwner(BUILTIN_THEME_ID, 'theme', ['frosted-glass'])).toEqual({
      id: BUILTIN_THEME_ID,
      useTweaks: true,
    })
  })
})
