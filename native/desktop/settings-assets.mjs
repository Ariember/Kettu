// Native settings use the same locale keys as the desktop catalog.
import console from 'node:console'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { runnerImport } from 'vite'
import { aliases, rows } from './settings-rows.mjs'

function messages(locale) {
  const file = readFileSync('../../src/shared/locales/' + locale + '/settings.json', 'utf8')
  const labels = JSON.parse(readFileSync('./assets/settings-labels.json', 'utf8'))
  const result = new Map(Object.entries(labels).map(([name, value]) => [name, value[locale]]))
  function collect(object, prefix) {
    for (const [id, value] of Object.entries(object)) {
      const name = prefix + id
      if (typeof value === 'string') result.set(name, value)
      else collect(value, name + '.')
    }
  }
  collect(JSON.parse(file), '')
  const common = readFileSync('../../src/shared/locales/' + locale + '/common.json', 'utf8')
  collect(JSON.parse(common).themeRecovery, 'common:themeRecovery.')
  const market = readFileSync('../../src/shared/locales/' + locale + '/marketplace.json', 'utf8')
  const { themes, redesign, published } = JSON.parse(market)
  collect(themes, 'marketplace:themes.')
  collect(redesign.publish, 'marketplace:redesign.publish.')
  result.set('marketplace:published.publish', published.publish)
  const session = readFileSync('../../src/shared/locales/' + locale + '/session.json', 'utf8')
  const { marketPublish, limitReached } = JSON.parse(session)
  collect(marketPublish, 'session:marketPublish.')
  collect(limitReached, 'session:limitReached.')
  const updates = JSON.parse(
    readFileSync('../../src/shared/locales/' + locale + '/updates.json', 'utf8'),
  )
  const report = JSON.parse(
    readFileSync('../../src/shared/locales/' + locale + '/report.json', 'utf8'),
  )
  collect(report, 'report:')
  collect(updates.releaseNotes, 'updates:releaseNotes.')
  collect(updates.browserExtension, 'updates:browserExtension.')
  result.set('updates:whatsNew', updates.whatsNew)
  result.set('updates:close', updates.close)
  const usage = readFileSync('../../src/shared/locales/' + locale + '/usage.json', 'utf8')
  const { settings, page, figures, foot } = JSON.parse(usage)
  collect(settings, 'usage:settings.')
  collect(figures, 'usage:figures.')
  collect(foot, 'usage:foot.')
  for (const key of ['sync', 'syncing', 'syncFailed', 'importing']) {
    result.set('usage:page.' + key, page[key])
  }
  return result
}

function textOf(dict, key) {
  // Chinese has one cardinal form. A few uninflected labels have no suffix.
  const base = key.replace(/_(one|other)$/, '')
  const value = dict.get(key) ?? dict.get(base + '_other') ?? dict.get(base)
  if (value === undefined) throw new Error('Missing settings translation: ' + key)
  return value
}

export async function compileSettings(output, referencedKeys, platform) {
  const en = messages('en')
  const zh = messages('zh-CN')
  const keys = new Set([...en.keys(), ...zh.keys()])
  for (const key of referencedKeys) {
    if (!keys.has(key)) throw new Error('Unknown settings translation: ' + key)
  }
  const translations = [...keys].sort().map((key) => {
    const pair = [key, textOf(en, key), textOf(zh, key)]
    return '(' + pair.map((field) => JSON.stringify(field)).join(',') + '),'
  })
  writeFileSync(join(output, 'settings_messages.rs'), '&[\n' + translations.join('\n') + '\n]\n')
  const { module, dependencies } = await runnerImport('../../src/shared/settings-catalog.ts', {
    configFile: false,
  })
  for (const path of dependencies) console.log('cargo:rerun-if-changed=' + path)
  const { CATALOG, keywordKeys, platformKey, sectionOfPart } = module
  // Search opens the section that actually renders the GPUI control.
  const desktopSection = (id, part) => {
    if (id === 'agents.workflow-custom-models') return 'workflows'
    return sectionOfPart(part)
  }
  const sectionVariant = (scope) =>
    scope
      .split('-')
      .map((part) => part[0].toUpperCase() + part.slice(1))
      .join('')
  const hostTable = await runnerImport('./preview/host-setting-fields.ts', { configFile: false })
  for (const path of hostTable.dependencies) console.log('cargo:rerun-if-changed=' + path)
  const scoped = new Set()
  for (const [section, keys] of Object.entries(hostTable.module.hostSettingFields)) {
    for (const id of keys) {
      if (
        !CATALOG[id] ||
        desktopSection(id, CATALOG[id].section) !== section ||
        scoped.has(id) ||
        !rows.some(([key, live]) => key === id && live)
      ) {
        throw new Error('Invalid remote settings row: ' + section + ' / ' + id)
      }
      scoped.add(id)
    }
  }
  const system = platform === 'darwin' || platform === 'win32' ? platform : 'linux'
  const entries = []
  const seen = new Set()
  for (const [id, live, scene = live] of rows) {
    const item = CATALOG[id]
    if (!item || seen.has(id)) throw new Error('Invalid settings row: ' + id)
    seen.add(id)
    // Honor catalog platform gates (`item.systems`). Keep `notifications.island` on all
    // desktop targets because GPUI renders the floating in-window activity island on Windows too.
    if (item.systems && !item.systems.includes(system) && id !== 'notifications.island') continue
    const scope = desktopSection(id, item.section)
    const section = sectionVariant(scope)
    const params = item.params?.(platform) ?? {}
    const words = (dict, key) => {
      if (!key) return ''
      const value = textOf(dict, platformKey(key, platform))
      return value.replace(/{{(\w+)}}/g, (_, name) => params[name] ?? '')
    }
    const label = [en, zh].map((dict) => words(dict, item.name))
    const description = [en, zh].map((dict) => words(dict, item.description))
    const terms = [en, zh].flatMap((dict) => keywordKeys(item).map((k) => words(dict, k)))
    const search = [...label, ...description, ...terms, aliases[id]]
      .filter(Boolean)
      .join(' ')
      .toLowerCase()
    const itemWords = [...label, ...terms, aliases[id]].filter(Boolean).join(' ').toLowerCase()
    const onHost = (key) =>
      JSON.stringify(
        [en, zh].map((dict) => {
          if (!key) return ''
          const base = platformKey(key, platform)
          return dict.get(base + '_web') ?? words(dict, key)
        }),
      )
    const host = scoped.has(id)
      ? 'Some(&HostText { title: ' +
        onHost(item.name) +
        ', description: ' +
        onHost(item.description) +
        ', group: ' +
        onHost(item.group) +
        ' })'
      : 'None'
    const anchor = (row) => (row === null ? 'None' : 'Some(' + JSON.stringify(row) + ')')
    entries.push(
      'SearchEntry { key: ' +
        JSON.stringify(id) +
        ', section: SectionId::' +
        section +
        ', live: ' +
        anchor(live) +
        ', scene: ' +
        anchor(scene) +
        ', agent_detail: ' +
        (scope === 'agents' && item.item === 'agent') +
        ', part: ' +
        JSON.stringify(item.section) +
        ', title: ' +
        JSON.stringify(label) +
        ', description: ' +
        JSON.stringify(description) +
        ', words: ' +
        JSON.stringify(search) +
        ', item_words: ' +
        JSON.stringify(itemWords) +
        ', host: ' +
        host +
        ' },',
    )
  }
  writeFileSync(join(output, 'settings_catalog.rs'), '&[\n' + entries.join('\n') + '\n]\n')
}
