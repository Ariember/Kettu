// Compile just the referenced Hugeicons and the built-in color roles into the native binary.
// No JavaScript or file reads are needed in the rendering path.
import console from 'node:console'
import { existsSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { join, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { Buffer } from 'node:buffer'
import { badgeLabel, renderBadge } from './badge-image.mjs'
import process from 'node:process'
import { parseRgba, parseTokens } from '../../tools/lint/contrast.mjs'
import { CUSTOMIZABLE_SHORTCUTS, builtinReservedShortcuts } from '../../src/shared/shortcuts.ts'
import {
  PLAYABLE_NOTIFICATION_SOUND_PRESETS,
  synthesizeNotificationSoundWav,
} from '../../src/shared/notification-sounds.ts'
import { compileSettings } from './settings-assets.mjs'
import { frameTokens } from './preview/frame-theme.ts'
import { compileFileIcons } from './file-icons.mjs'

const output = process.argv[2]
compileFileIcons(output)
const refs = JSON.parse(readFileSync(process.argv[3], 'utf8'))
if (process.env.CARGO_CFG_TARGET_OS === 'windows') {
  const badges = Array.from({ length: 10 }, (_, i) => renderBadge(badgeLabel(i + 1), 32))
  writeFileSync(join(output, 'taskbar.rgba'), Buffer.concat(badges))
}
for (const preset of PLAYABLE_NOTIFICATION_SOUND_PRESETS) {
  writeFileSync(join(output, preset + '.wav'), synthesizeNotificationSoundWav(preset))
}
const shortcutLabels = (lang) =>
  JSON.parse(readFileSync('../../src/shared/locales/' + lang + '/settings.json', 'utf8')).shortcuts
    .items
const en = shortcutLabels('en')
const zh = shortcutLabels('zh-CN')
const shortcuts = CUSTOMIZABLE_SHORTCUTS.map(({ id, group, defaultKeys }) => {
  const fields = {
    row_id: id,
    default_combo: defaultKeys,
    en_title: en[id].name,
    zh_title: zh[id].name,
    en_desc: en[id].description,
    zh_desc: zh[id].description,
  }
  const strings = Object.entries(fields).map(([k, v]) => k + ':' + JSON.stringify(v))
  const section = group[0].toUpperCase() + group.slice(1)
  return 'ShortcutDef { group: ShortcutGroup::' + section + ', ' + strings.join(',') + ' }'
})
writeFileSync(join(output, 'shortcuts.rs'), '[\n' + shortcuts.join(',\n') + '\n]\n')
// Cargo's target can differ from the Node process running this build script.
const target = process.env.CARGO_CFG_TARGET_OS
const platform = target === 'macos' ? 'darwin' : target === 'windows' ? 'win32' : target
if (
  !process.env.CARGO_FEATURE_BUNDLED_HOST &&
  platform === process.platform &&
  (platform === 'darwin' || platform === 'linux')
) {
  const { buildWebSurface } = await import('./web-surface/build.mjs')
  buildWebSurface(output, platform)
}
const reserved = builtinReservedShortcuts(platform ?? process.platform, true).map(
  ({ id, keys }) => '(' + JSON.stringify(id) + ', ' + JSON.stringify(keys) + ')',
)
writeFileSync(join(output, 'reserved_shortcuts.rs'), '&[\n' + reserved.join(',\n') + '\n]\n')
const help = (lang) =>
  JSON.parse(readFileSync('../../src/shared/locales/' + lang + '/shell.json', 'utf8')).shortcuts
const english = help('en'),
  chinese = help('zh-CN')
const labels = Object.keys(english)
  .filter((key) => typeof english[key] === 'string')
  .map(
    (key) =>
      JSON.stringify(key) +
      ' => t.tr(' +
      JSON.stringify(english[key]) +
      ',' +
      JSON.stringify(chinese[key]) +
      '),',
  )
writeFileSync(
  join(output, 'shortcut_labels.rs'),
  'match action {\n' + labels.join('\n') + '\n _ => panic!("Unknown shortcut {action}"),\n}\n',
)
const sessionCopy = (lang) =>
  JSON.parse(readFileSync('../../src/shared/locales/' + lang + '/session.json', 'utf8'))
const sessionEn = sessionCopy('en')
const sessionZh = sessionCopy('zh-CN')
const toolLabels = Object.entries(sessionEn.kettuTool).map(([key, name]) => {
  const zh = sessionZh.kettuTool[key]
  if (!zh) throw new Error('Missing tool translation for ' + key)
  return `${JSON.stringify(key)} => Some(t.tr(${JSON.stringify(name)}, ${JSON.stringify(zh)})),`
})
writeFileSync(
  join(output, 'tool_labels.rs'),
  'match tool {\n' + toolLabels.join('\n') + '\n_ => None,\n}\n',
)
const memoryProposals = ['proposal', 'botProposal'].flatMap((scope) =>
  Object.entries(sessionEn.memory[scope]).map(([op, words]) => {
    const zh = sessionZh.memory[scope][op]
    const fields = Object.entries(words).map(([key, en]) => {
      if (!zh[key])
        throw new Error('Missing memory translation for ' + scope + '.' + op + '.' + key)
      return `${key}: t.tr(${JSON.stringify(en)}, ${JSON.stringify(zh[key])})`
    })
    return `(${scope === 'botProposal'}, ${JSON.stringify(op)}) => ProposalWords { ${fields.join(', ')} },`
  }),
)
writeFileSync(
  join(output, 'memory_proposals.rs'),
  'match (bot, op) {\n' + memoryProposals.join('\n') + '\n_ => return None,\n}\n',
)
// Use the same time-of-day and returning-user phrases as NewSessionView.
const greetingEn = sessionEn.newSession.greeting
const greetingZh = sessionZh.newSession.greeting
const phrases = (g, key) => {
  if (key === 'first') return [g.first]
  const hello = g.hello[key]
  return [...(hello ? [hello] : []), ...(g.lines[key] ?? [])]
}
const moments = ['first', 'back', ...Object.keys(greetingEn.lines)].map((key) => {
  const first = phrases(greetingEn, key)
  const second = phrases(greetingZh, key)
  if (!first.length || first.length !== second.length) {
    throw new Error('Missing greeting translations for ' + key)
  }
  const variant = key[0].toUpperCase() + key.slice(1)
  const pairs = first.map((s, i) => '(' + JSON.stringify(s) + ',' + JSON.stringify(second[i]) + ')')
  return 'Moment::' + variant + ' => &[' + pairs.join(',') + '],'
})
writeFileSync(join(output, 'greetings.rs'), 'match self {\n' + moments.join('\n') + '\n}\n')

// GPUI rasterizes SVG images at twice the intrinsic size. The largest mark
// on the board is 38 logical pixels. Preserve the viewBox and bound the
// offscreen filter surfaces, including the edge highlight and its erosion.
const fox = readFileSync('assets/kettu-fox.svg', 'utf8')
if (!/^<svg [^>]*width="\d+" height="\d+"[^>]*viewBox=/.test(fox)) {
  throw new Error('Missing fox artwork dimensions')
}
writeFileSync(
  join(output, 'board-fox.svg'),
  fox.replace(/width="\d+" height="\d+"/, 'width="64" height="64"'),
)
await compileSettings(output, refs.settings, platform ?? process.platform)
const entries = []
function add(name, viewBox, body) {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="' + viewBox + '">' + body + '</svg>'
  entries.push(JSON.stringify(name) + ' => Some(br##"' + svg + '"##),')
}

function addGlyph(name, paths) {
  const body = paths
    .map(([tag, attrs]) => {
      const props = Object.entries(attrs)
        .filter(([key]) => key !== 'key')
        .map(([key, value]) => {
          const attr = key.replace(/[A-Z]/g, (c) => '-' + c.toLowerCase())
          return attr + '="' + (key === 'strokeWidth' ? '1.9' : value) + '"'
        })
      return '<' + tag + ' ' + props.join(' ') + '/>'
    })
    .join('')
  add(name, '0 0 24 24', '<g fill="none" color="black">' + body + '</g>')
}

// Resolve ESM exports, but watch through pnpm's link so a replacement package
// is visible even when the previous store directory still exists.
const iconPackage = '@hugeicons/core-free-icons'
const installed = createRequire(import.meta.url)
  .resolve.paths(iconPackage)
  .map((dir) => join(dir, iconPackage))
  .find((dir) => existsSync(join(dir, 'package.json')))
if (!installed) throw new Error('Missing package manifest for ' + iconPackage)
const store = realpathSync(installed) + sep
console.log('cargo:rerun-if-changed=' + join(installed, 'package.json'))
const glyphs = new Map()
for (const name of new Set([...refs.icons, 'Folder01Icon'])) {
  const url = import.meta.resolve(iconPackage + '/' + name)
  const file = fileURLToPath(url)
  const source = file.startsWith(store) ? join(installed, file.slice(store.length)) : file
  console.log('cargo:rerun-if-changed=' + source)
  glyphs.set(name, (await import(url)).default)
}
for (const name of refs.icons) addGlyph(name, glyphs.get(name))
// The dashed outline distinguishes No project from a regular folder.
addGlyph(
  'NoProjectMark',
  glyphs.get('Folder01Icon').map(([tag, attrs]) => [
    tag,
    {
      ...attrs,
      strokeDasharray: '1.75 3.708',
      strokeDashoffset: 2,
    },
  ]),
)

for (const name of [
  'ClaudeMark',
  'CodexMark',
  'OpenCodeMark',
  'AntigravityMark',
  'DevinMark',
  'FakeAgentMark',
  'CopilotMark',
  'FolderMark',
  'WindowsMark',
  'LinuxMark',
  'AppleMark',
  'MuseMark',
  'CueMark',
  'DotsMark',
]) {
  const svg = readFileSync('assets/marks/' + name + '.svg', 'utf8').trim()
  entries.push(JSON.stringify(name) + ' => Some(br##"' + svg + '"##),')
}
writeFileSync(join(output, 'icons.rs'), 'match name {\n' + entries.join('\n') + '\n_ => None\n}\n')

const css = readFileSync('assets/tokens.css', 'utf8')
const { light, dark } = parseTokens(css)
for (const kind of ['artifact', 'plugin']) {
  const themes = [light, dark].map((palette) => ({
    mode: palette === dark ? 'dark' : 'light',
    tokens: frameTokens(kind, (key) => {
      const name = '--' + key
      const value = palette.get(name) ?? light.get(name)
      if (!value || !parseRgba(value)) throw new Error('Expected a frame color for ' + name)
      return value
    }),
  }))
  writeFileSync(join(output, kind + '-themes.json'), JSON.stringify(themes))
}
const roles = css
  .split('\n[data-theme] {')
  .at(-1)
  .replace(/\/\*[\s\S]*?\*\//g, '')
for (const [, key, value] of roles.matchAll(/(--[\w-]+)\s*:\s*([^;]+)/g)) {
  for (const palette of [light, dark]) palette.set(key, value.trim().replace(/\s+/g, ' '))
}

function parseOklch(value) {
  const match = value.match(
    /^oklch\(\s*([\d.]+)(%?)\s+([\d.]+)\s+([\d.]+)(?:deg)?(?:\s*\/\s*([\d.]+)(%?))?\s*\)$/,
  )
  if (!match) return
  const L = Number(match[1]) / (match[2] ? 100 : 1)
  const C = Number(match[3])
  const H = (Number(match[4]) * Math.PI) / 180
  const alpha = match[5] ? Number(match[5]) / (match[6] ? 100 : 1) : 1
  const a = C * Math.cos(H)
  const b = C * Math.sin(H)
  return oklab(L, a, b, alpha)
}

function oklab(L, a, b, alpha) {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3
  const toSrgb = (c) => {
    const clamped = Math.min(1, Math.max(0, c))
    const gamma = clamped <= 0.0031308 ? 12.92 * clamped : 1.055 * clamped ** (1 / 2.4) - 0.055
    return gamma * 255
  }
  return [
    toSrgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    toSrgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    toSrgb(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
    Math.min(1, Math.max(0, alpha)),
  ]
}

// File tiles cap lightness and terminal samples set it, keeping the source hue and chroma.
function relativeLightness(base, target, cap) {
  const [r, g, b] = base.slice(0, 3).map((channel) => {
    const v = channel / 255
    return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  })
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
  const lightness = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s
  if (cap && lightness <= target) return base
  return oklab(
    target,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    base[3],
  )
}

// Resolve the built-in palette's sRGB aliases and alpha mixes. Gradients, shadows and sizes
// are not colors. Refuse a new color expression at build time when a view first uses it.
function resolve(value, palette, depth = 0) {
  if (!value || depth > 16) return
  if (value === 'transparent') return [0, 0, 0, 0]
  if (value === 'white') return [255, 255, 255, 1]
  if (value === 'black') return [0, 0, 0, 1]
  const color = parseRgba(value) ?? parseOklch(value)
  if (color) return color
  const alias = value.match(/^var\((--[\w-]+)\)$/)
  const next = (v) => resolve(v, palette, depth + 1)
  if (alias) return next(palette.get(alias[1]) ?? light.get(alias[1]))
  const fixed = value.match(/^oklch\(from (var\(--[\w-]+\)) ([\d.]+) c h\)$/)
  if (fixed) {
    const base = next(fixed[1])
    return base && relativeLightness(base, Number(fixed[2]), false)
  }
  const tile = value.match(/^oklch\(from (var\(--[\w-]+\)) min\(l, ([\d.]+)\) c h\)$/)
  if (tile) {
    const base = next(tile[1])
    return base && relativeLightness(base, Number(tile[2]), true)
  }
  const relative = value.match(/^rgb\(from (var\(--[\w-]+\)) r g b \/ ([\d.]+)(%?)\)$/)
  if (relative) {
    const base = next(relative[1])
    if (!base) return
    return [...base.slice(0, 3), Number(relative[2]) / (relative[3] ? 100 : 1)]
  }
  if (value.startsWith('light-dark(')) {
    const args = value.slice(11, -1)
    let level = 0
    for (let i = 0; i < args.length; i++) {
      if (args[i] === '(') level++
      if (args[i] === ')') level--
      if (level === 0 && args[i] === ',') {
        return next((palette === dark ? args.slice(i + 1) : args.slice(0, i)).trim())
      }
    }
  }
  const mix = value
    .replace(/^color-mix\(\s+/, 'color-mix(')
    .replace(/\s+\)$/, ')')
    .match(/^color-mix\(in srgb, ([^,]+?)(?: ([\d.]+)%)?, (.+?)(?: ([\d.]+)%)?\)$/)
  if (!mix) return
  const a = next(mix[1]),
    b = next(mix[3])
  if (!a || !b) return
  const weight = mix[2] ? Number(mix[2]) / 100 : 1 - Number(mix[4] ?? 50) / 100
  const left = a[3] * weight,
    right = b[3] * (1 - weight)
  return [0, 1, 2]
    .map((i) => (a[i] * left + b[i] * right) / (left + right || 1))
    .concat(left + right)
}
function hex(c) {
  return (
    '0x' +
    c
      .map((n, i) =>
        Math.round(i === 3 ? n * 255 : n)
          .toString(16)
          .padStart(2, '0'),
      )
      .join('')
  )
}
const colors = new Map()
for (const [name, value] of light) {
  const a = resolve(value, light)
  const b = resolve(dark.get(name) ?? value, dark)
  if (a && b) colors.set(name.slice(2), [hex(a), hex(b)])
}
for (const name of refs.colors) {
  if (!colors.has(name)) throw new Error('Unknown native color --' + name)
}
const arms = Array.from(
  colors,
  ([key, values]) => JSON.stringify(key) + ' => [' + values.join(',') + '],',
)
writeFileSync(
  join(output, 'colors.rs'),
  'match name {\n' + arms.join('\n') + '\n_ => panic!("Unknown color --{name}"),\n}\n',
)

// Preserve alias and mix dependencies as data. Custom palettes then update
// derived surfaces, text and hover states with no CSS parser in the client.
function themeColorRecipe(value, palette) {
  const alias = value.match(/^var\((--[\w-]+)\)$/)
  if (alias) return alias[1].slice(2)
  if (value.startsWith('light-dark(')) {
    const args = value.slice(11, -1)
    let level = 0
    for (let i = 0; i < args.length; i++) {
      if (args[i] === '(') level++
      if (args[i] === ')') level--
      if (level === 0 && args[i] === ',') {
        return themeColorRecipe(
          (palette === dark ? args.slice(i + 1) : args.slice(0, i)).trim(),
          palette,
        )
      }
    }
  }
  const mix = value.match(/^color-mix\(in srgb, ([^,]+?)(?: ([\d.]+)%)?, (.+?)(?: ([\d.]+)%)?\)$/)
  if (mix) {
    const weight = mix[2] ? Number(mix[2]) / 100 : 1 - Number(mix[4] ?? 50) / 100
    return [themeColorRecipe(mix[1], palette), themeColorRecipe(mix[3], palette), weight]
  }
  return Number(hex(resolve(value, palette)))
}
const recipes = {}
for (const name of colors.keys()) {
  const key = '--' + name
  recipes[name] = [
    themeColorRecipe(light.get(key), light),
    themeColorRecipe(dark.get(key) ?? light.get(key), dark),
  ]
}
writeFileSync(join(output, 'theme-colors.json'), JSON.stringify(recipes))
const themeIcons = refs.icons
writeFileSync(join(output, 'theme-icon-names.rs'), '&' + JSON.stringify(themeIcons))
if (process.env.CARGO_FEATURE_VISUAL_TESTS) {
  const { visualThemes } = await import('./preview/themes-fixture.mjs')
  await visualThemes(output, themeIcons)
}
