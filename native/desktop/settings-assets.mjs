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
  collect(JSON.parse(session).marketPublish, 'session:marketPublish.')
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
  const { settings, page } = JSON.parse(usage)
  collect(settings, 'usage:settings.')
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

export async function compileSettings(output, sources, platform) {
  const en = messages('en')
  const zh = messages('zh-CN')
  const keys = new Set([...en.keys(), ...zh.keys()])
  for (const [, key] of sources.matchAll(/\.setting\(\s*"([^"]+)"/g)) {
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
    const section = sectionOfPart(part)
    if (section === 'layout' || id === 'appearance.always-on-top') return 'appearance'
    if (section === 'hosts') return 'remote'
    if (section === 'ssh-servers' || id.startsWith('terminal.font-')) return 'devtools'
    if (id.startsWith('migration.')) return 'migration'
    if (id.startsWith('usage.')) return 'usage'
    if (
      id === 'bots.mcp-tools' ||
      id.startsWith('agents.bots-') ||
      id === 'conversation.auto-archive-finished-bot-work'
    )
      return 'bots'
    if (id === 'agents.workflow-custom-models') return 'workflows'
    if (id === 'browser.remembered-sites') return 'browser'
    if (
      id === 'general.prompt-cache-drop-notice' ||
      id === 'conversation.prompt-cache-expiry-notice'
    )
      return 'conversation'
    if (
      [
        'general.session-titles',
        'general.localize-upstream-titles',
        'general.session-title-constraints',
        'general.prompt-suggestions',
        'general.thinking-translation-model',
      ].includes(id)
    )
      return 'agents'
    return section
  }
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
  const entries = []
  const seen = new Set()
  for (const [id, live, scene = live] of rows) {
    const item = CATALOG[id]
    if (!item || seen.has(id)) throw new Error('Invalid settings row: ' + id)
    seen.add(id)
    if (id === 'appearance.mac-sync-app-bundle-icon' && platform !== 'darwin') continue
    if (id === 'appearance.toolbar-pin' && platform !== 'darwin') continue
    if (id === 'terminal.ctrl-copy-paste' && platform === 'darwin') continue
    if (id.startsWith('system-permissions.') && platform !== 'darwin') continue
    if (
      ['computer-use.accessibility', 'computer-use.screen-recording'].includes(id) &&
      platform !== 'darwin'
    )
      continue
    if (id === 'computer-use.windows' && platform !== 'win32') continue
    if (id === 'computer-use.desktop' && platform !== 'linux') continue
    const scope = desktopSection(id, item.section)
    const section = scope[0].toUpperCase() + scope.slice(1)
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
    const itemWords = [label[0], ...terms].filter(Boolean).join(' ').toLowerCase()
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
