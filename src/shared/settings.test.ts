import { describe, expect, it } from 'vitest'
import {
  AGENT_COLORS,
  DEFAULT_CODE_SIZE,
  DEFAULT_SETTINGS,
  DEFAULT_TERMINAL_FONT_SIZE,
  DEFAULT_TEXT_SIZE,
  SIDEBAR_PAGES,
  ZOOM_LEVELS,
  agentColor,
  isAgentColor,
  isCodeSize,
  isTerminalFontSize,
  isTextSize,
  isZoomLevel,
  migrateCodeSize,
  nextAgentColor,
  normalizeCodeSize,
  normalizeTextSize,
  normalizeZoom,
  stepZoom,
  type AddedAgent,
} from './settings'
import { settingsPlace } from './settings-catalog'

function added(id: AddedAgent['id'], color?: AddedAgent['color']): AddedAgent {
  return {
    id,
    name: id,
    configDir: `/tmp/${id}`,
    created: true,
    ...(color ? { color } : {}),
  }
}

describe('agentColor palette helpers', () => {
  it('validates the 6-color palette', () => {
    expect(AGENT_COLORS).toEqual(['teal', 'violet', 'amber', 'rose', 'green', 'slate'])
    for (const color of AGENT_COLORS) {
      expect(isAgentColor(color)).toBe(true)
    }
    expect(isAgentColor('blue')).toBe(false)
    expect(isAgentColor(null)).toBe(false)
  })

  it('returns null for default agents and resolves explicit or indexed colors for added agents', () => {
    const list: AddedAgent[] = [
      added('antigravity~work', 'violet'),
      added('codex~second'), // legacy entry without persisted color falls back by index (1 -> violet)
      added('claude-code~third', 'amber'),
    ]
    expect(agentColor(list, 'antigravity')).toBeNull()
    expect(agentColor(list, 'codex')).toBeNull()
    expect(agentColor(list, 'antigravity~work')).toBe('violet')
    expect(agentColor(list, 'codex~second')).toBe('violet')
    expect(agentColor(list, 'claude-code~third')).toBe('amber')
  })

  it('picks the first unused color and wraps to teal when all 6 colors are taken', () => {
    expect(nextAgentColor([])).toBe('teal')
    expect(nextAgentColor([added('antigravity~1', 'teal')])).toBe('violet')
    const allSix = AGENT_COLORS.map((color, i) => added(`antigravity~a${i}`, color))
    expect(nextAgentColor(allSix)).toBe('teal')
  })
})

it('keeps Sessions out of customizable SIDEBAR_PAGES', () => {
  expect(SIDEBAR_PAGES).not.toContain('sessions')
})

it('opens Updates as a top-level settings section', () => {
  expect(settingsPlace('updates', null)).toEqual({ section: 'updates', item: null })
})

describe('Size defaults, migrations, and zoom stepping', () => {
  it('defaults text size to 15, code size to 12, terminal size to 13, and zoom to 100%', () => {
    expect(DEFAULT_TEXT_SIZE).toBe(15)
    expect(DEFAULT_CODE_SIZE).toBe(12)
    expect(DEFAULT_TERMINAL_FONT_SIZE).toBe(13)
    expect(DEFAULT_SETTINGS.appearance.uiSize).toBe(13)
    expect(DEFAULT_SETTINGS.appearance.textSize).toBe(15)
    expect(DEFAULT_SETTINGS.appearance.codeSize).toBe(12)
    expect(DEFAULT_SETTINGS.terminal.fontSize).toBe(13)
    expect(DEFAULT_SETTINGS.appearance.zoom).toBe(1)
  })

  it('migrates legacy text sizes (small/default/large -> 14/15/16) and code sizes (-1/0/+1 and small/default/large -> 11/12/13)', () => {
    expect(normalizeTextSize('small')).toBe(14)
    expect(normalizeTextSize('default')).toBe(15)
    expect(normalizeTextSize('large')).toBe(16)
    expect(normalizeTextSize(12)).toBe(12)
    expect(normalizeTextSize(22)).toBe(22)
    expect(normalizeTextSize(11)).toBeNull()
    expect(normalizeTextSize(23)).toBeNull()
    expect(isTextSize(15)).toBe(true)
    expect(isTextSize('default')).toBe(false)

    expect(normalizeCodeSize('small')).toBe(11)
    expect(normalizeCodeSize('default')).toBe(12)
    expect(normalizeCodeSize('large')).toBe(13)
    expect(migrateCodeSize(-1)).toBe(11)
    expect(migrateCodeSize(0)).toBe(12)
    expect(migrateCodeSize(1)).toBe(13)
    expect(migrateCodeSize('small')).toBe(11)
    expect(migrateCodeSize('default')).toBe(12)
    expect(migrateCodeSize('large')).toBe(13)
    expect(migrateCodeSize(10)).toBe(10)
    expect(migrateCodeSize(20)).toBe(20)
    // Only stored preferences accept the legacy size offsets.
    expect(normalizeCodeSize(-1)).toBeNull()
    expect(normalizeCodeSize(0)).toBeNull()
    expect(normalizeCodeSize(1)).toBeNull()
    expect(isCodeSize(12)).toBe(true)
    expect(isCodeSize(9)).toBe(false)

    expect(isTerminalFontSize(9)).toBe(true)
    expect(isTerminalFontSize(12)).toBe(true)
    expect(isTerminalFontSize(13)).toBe(true)
    expect(isTerminalFontSize(14)).toBe(true)
    expect(isTerminalFontSize(24)).toBe(true)
    expect(isTerminalFontSize(8)).toBe(false)
    expect(isTerminalFontSize(25)).toBe(false)
  })

  it('accepts whole-percent zoom factors 50%-200% and steps monotonically through the 8 zoom presets', () => {
    expect(ZOOM_LEVELS).toEqual([0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2])
    expect(normalizeZoom(0.5)).toBe(0.5)
    expect(normalizeZoom(1.15)).toBe(1.15)
    expect(normalizeZoom(2)).toBe(2)
    expect(normalizeZoom(0.49)).toBeNull()
    expect(normalizeZoom(2.01)).toBeNull()
    expect(normalizeZoom(1.155)).toBeNull()
    expect(isZoomLevel(1.75)).toBe(true)
    expect(isZoomLevel(2.5)).toBe(false)

    expect(stepZoom(0.8, 1)).toBe(0.9)
    expect(stepZoom(1, 1)).toBe(1.1)
    expect(stepZoom(1.5, 1)).toBe(1.75)
    expect(stepZoom(1.75, 1)).toBe(2)
    expect(stepZoom(2, 1)).toBe(2)

    expect(stepZoom(2, -1)).toBe(1.75)
    expect(stepZoom(1.75, -1)).toBe(1.5)
    expect(stepZoom(0.9, -1)).toBe(0.8)
    expect(stepZoom(0.8, -1)).toBe(0.8)
    expect(stepZoom(0.6, -1)).toBe(0.6)
    expect(stepZoom(0.6, 1)).toBe(0.8)

    // Stepping from a typed custom value jumps to the adjacent preset in that direction.
    expect(stepZoom(1.05, 1)).toBe(1.1)
    expect(stepZoom(1.05, -1)).toBe(1)
    expect(stepZoom(1.33, 1)).toBe(1.5)
    expect(stepZoom(1.33, -1)).toBe(1.25)

    expect(stepZoom(0.6, 0)).toBe(1)
    expect(stepZoom(1.75, 0)).toBe(1)
    expect(stepZoom(2, 0)).toBe(1)
  })
})
