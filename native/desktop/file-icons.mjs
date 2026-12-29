// Material Icon Theme (MIT) https://github.com/material-extensions/vscode-material-icon-theme
// Build sorted lookup tables so the UI never parses a manifest or opens a project-supplied URL.
import { readFileSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'
import { Buffer } from 'node:buffer'

export function compileFileIcons(output) {
  const root = '../../node_modules/material-icon-theme'
  const theme = JSON.parse(readFileSync(join(root, 'dist/material-icons.json'), 'utf8'))
  const files = new Map()
  const paths = []
  const chunks = []
  let offset = 0
  const image = (id) => {
    if (files.has(id)) return files.get(id)
    const file = basename(theme.iconDefinitions[id].iconPath)
    const svg = readFileSync(join(root, 'icons', file), 'utf8')
    const bytes = Buffer.from(
      svg.replace(/<svg\b[^>]*>/, (tag) =>
        tag
          .replace(/\s(?:width|height)="[^"]*"/g, '')
          .replace('<svg', '<svg width="24" height="24"'),
      ),
    )
    const key = JSON.stringify('material/' + file)
    files.set(id, key)
    chunks.push(bytes)
    paths.push([key, offset, offset + bytes.length])
    offset += bytes.length
    return key
  }
  const tables = [
    ['NAMES', 'fileNames', theme.file],
    ['EXTENSIONS', 'fileExtensions'],
    ['FOLDERS', 'folderNames', theme.folder],
    ['EXPANDED', 'folderNamesExpanded', theme.folderExpanded],
  ].map(([name, field, fallback]) => {
    const index = (entries) =>
      new Map(Object.entries(entries).map(([key, id]) => [key.toLowerCase(), id]))
    const dark = index(theme[field])
    const light = index(theme.light[field])
    if (fallback) dark.set('', fallback)
    const keys = [...new Set([...dark.keys(), ...light.keys()])].sort()
    const entries = keys.map((key) => {
      const normal = image(dark.get(key))
      const day = light.has(key) ? image(light.get(key)) : normal
      return '(' + JSON.stringify(key) + ', ' + normal + ', ' + day + ')'
    })
    return 'static ' + name + ': &[Entry] = &[\n' + entries.join(',\n') + '\n];'
  })
  paths.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
  const bytes = paths.map((row) => '(' + row.join(', ') + ')')
  tables.push('static IMAGES: &[(&str, usize, usize)] = &[\n' + bytes.join(',\n') + '\n];')
  writeFileSync(join(output, 'file-icons.rs'), tables.join('\n') + '\n')
  writeFileSync(join(output, 'file-icons.bin'), Buffer.concat(chunks))
}
