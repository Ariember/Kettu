// Compile just the referenced Hugeicons and the built-in color roles into the native binary.
// No JavaScript or file reads are needed in the rendering path.
import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import process from 'node:process'
import { parseRgba, parseTokens } from '../../tools/lint/contrast.mjs'
import { CUSTOMIZABLE_SHORTCUTS, builtinReservedShortcuts } from '../../src/shared/shortcuts.ts'
import { NO_PROJECT_ICON } from '../../src/renderer/src/features/shell/no-project-icon.ts'

const output = process.argv[2]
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
// Use the same time-of-day and returning-user phrases as NewSessionView.
const greetings = (lang) =>
  JSON.parse(readFileSync('../../src/shared/locales/' + lang + '/session.json', 'utf8')).newSession
    .greeting
const greetingEn = greetings('en')
const greetingZh = greetings('zh-CN')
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

const renderer = (path) => readFileSync(join('../../src/renderer/src', path), 'utf8')
// GPUI rasterizes SVG images at twice the intrinsic size. The largest mark
// on the board is 38 logical pixels. Preserve the viewBox and bound the
// offscreen filter surfaces, including the edge highlight and its erosion.
const fox = renderer('assets/kettu-fox.svg')
if (!/^<svg [^>]*width="\d+" height="\d+"[^>]*viewBox=/.test(fox)) {
  throw new Error('Missing fox artwork dimensions')
}
writeFileSync(
  join(output, 'board-fox.svg'),
  fox.replace(/width="\d+" height="\d+"/, 'width="64" height="64"'),
)
const sources = readdirSync('src', { recursive: true })
  .filter((p) => p.endsWith('.rs'))
  .sort()
  .map((p) => readFileSync(join('src', p), 'utf8'))
  .join('\n')
const names = new Set(Array.from(sources.matchAll(/"([A-Z][A-Za-z0-9]+Icon)"/g), (m) => m[1]))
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

for (const name of [...names].sort()) {
  const { default: paths } = await import('@hugeicons/core-free-icons/' + name)
  addGlyph(name, paths)
}
addGlyph('NoProjectMark', NO_PROJECT_ICON)

// Reuse the actual monochrome paths and view boxes from the renderer's agent marks.
function constant(source, name) {
  const match = source.match(new RegExp('const ' + name + " =\\s*'([^']+)'"))
  if (!match) throw new Error('Missing artwork constant ' + name)
  return match[1]
}
const path = (d) => '<path d="' + d + '"/>'
for (const [name, file, key] of [
  ['ClaudeMark', 'claude-code', 'CLAUDE'],
  ['CodexMark', 'codex', 'CODEX'],
  ['OpenCodeMark', 'opencode', 'OPENCODE_FRAME'],
  ['AntigravityMark', 'antigravity', 'SWOOSH'],
  ['DevinMark', 'devin', 'DEVIN'],
]) {
  const mark = renderer('components/agents/marks/' + file + '.tsx')
  add(name, constant(mark, 'viewBox'), path(constant(mark, key)))
}
const fakeAgent = renderer('components/agents/marks/fake-agent.tsx')
const placeholder = fakeAgent.match(/<rect[\s\S]*?\/>/)?.[0]
if (!placeholder) throw new Error('Missing Fake agent mark')
add(
  'FakeAgentMark',
  constant(fakeAgent, 'viewBox'),
  placeholder
    .replace('strokeDasharray', 'stroke-dasharray')
    .replace('strokeWidth={2}', 'stroke-width="2"')
    .replace('currentColor', 'black'),
)
const copilot = renderer('components/agents/marks/copilot.tsx')
add(
  'CopilotMark',
  constant(copilot, 'viewBox'),
  '<g fill-rule="evenodd">' +
    ['COPILOT_BODY', 'COPILOT_EYE_LEFT', 'COPILOT_EYE_RIGHT']
      .map((key) => path(constant(copilot, key)))
      .join('') +
    '</g>',
)
const folder = renderer('features/shell/project-icon.tsx')
add(
  'FolderMark',
  '0 0 24 24',
  path(constant(folder, 'FOLDER_TAB_PATH')) + path(constant(folder, 'FOLDER_BODY_PATH')),
)
const system = renderer('components/system-logo.tsx')
for (const name of ['windows', 'linux', 'apple']) {
  const shape = system.split('  ' + name + ': {')[1].split('},')[0]
  const box = shape.match(/viewBox: '([^']+)'/)?.[1] ?? constant(system, 'PADDED')
  add(name[0].toUpperCase() + name.slice(1) + 'Mark', box, path(shape.match(/d: '([^']+)'/)[1]))
}
writeFileSync(join(output, 'icons.rs'), 'match name {\n' + entries.join('\n') + '\n_ => None\n}\n')

const css = renderer('styles/tokens.css')
const { light, dark } = parseTokens(css)
const roles = css
  .split('\n[data-theme] {')
  .at(-1)
  .replace(/\/\*[\s\S]*?\*\//g, '')
for (const [, key, value] of roles.matchAll(/(--[\w-]+)\s*:\s*([^;]+)/g)) {
  for (const palette of [light, dark]) palette.set(key, value.trim().replace(/\s+/g, ' '))
}

// Resolve the built-in palette's sRGB aliases and alpha mixes. Gradients, shadows and sizes
// are not colors. Refuse a new color expression at build time when a view first uses it.
function resolve(value, palette, depth = 0) {
  if (!value || depth > 16) return
  if (value === 'transparent') return [0, 0, 0, 0]
  if (value === 'white') return [255, 255, 255, 1]
  if (value === 'black') return [0, 0, 0, 1]
  const color = parseRgba(value)
  if (color) return color
  const alias = value.match(/^var\((--[\w-]+)\)$/)
  const next = (v) => resolve(v, palette, depth + 1)
  if (alias) return next(palette.get(alias[1]) ?? light.get(alias[1]))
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
  const mix = value.match(/^color-mix\(in srgb, ([^,]+?)(?: ([\d.]+)%)?, (.+?)(?: ([\d.]+)%)?\)$/)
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
for (const [, name] of sources.matchAll(/\.c\(\s*"([^"]+)"/g)) {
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
