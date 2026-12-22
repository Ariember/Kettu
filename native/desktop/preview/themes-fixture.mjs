// Share the real theme service and an isolated profile between the desktop
// IPC tests and the native screenshot runner. No user settings or network.
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'
import { runnerImport } from './host-import.mjs'

const shared = path.resolve(import.meta.dirname, '../../../src/shared')
const {
  module: { LiveSettings, SettingsService },
  dependencies,
} = await runnerImport(join(import.meta.dirname, 'live-settings.ts'), {
  configFile: false,
  envDir: false,
  resolve: { alias: { '@shared': shared } },
  logLevel: 'silent',
})
export const fixture = (name) => join(shared, 'theme-fixtures', name)
export async function openProfile(profile, market, launchLocale, packageHost) {
  const settings = new LiveSettings(profile, 'en', launchLocale)
  await settings.load()
  await settings.bind(async () => {})
  if (market) settings.themes.bindMarket(market)
  const service = new SettingsService(
    { profile, locale: () => settings.locale(), emit: () => {}, ...packageHost },
    settings,
    async () => {},
  )
  return { settings, request: (data) => service.handle(0, 1, data) }
}

// Only the visual-tests feature compiles the resulting wire responses.
export async function visualThemes(output, icons) {
  for (const file of dependencies) console.log('cargo:rerun-if-changed=' + file)
  const profile = await mkdtemp(join(tmpdir(), 'gpui-theme-visual-'))
  try {
    const { request } = await openProfile(profile)
    let { manifest } = await request({ action: 'themeState', icons })
    const change = async (action, data) => {
      const reply = await request({ action, ...data, generation: manifest.generation })
      if (!reply.manifest || reply.issue) throw new Error('Failed to load visual theme')
      manifest = reply.manifest
    }
    const snapshot = async (projection = manifest, id) => {
      const pages = []
      let offset = projection.assetCount ? 0 : null
      while (offset !== null) {
        const page = await request({
          ...(id ? { action: 'themePreviewAssets', id } : { action: 'themeAssets' }),
          generation: projection.generation,
          offset,
        })
        pages.push(page)
        offset = page.next
      }
      return { manifest: projection, pages }
    }
    const builtin = await snapshot()
    const install = async (name) => change('themeInstall', { confirmed: true, path: fixture(name) })
    await install('frosted-glass')
    await change('themeMix', { part: 'themeIcons', choice: true })
    const glass = await snapshot()
    await install('retro-terminal')
    const retro = await snapshot()
    await change('themeChoose', { id: 'kettu' })
    await change('themeMix', { part: 'themeIcons', choice: false })
    const restored = await snapshot()
    restored.previews = Object.create(null)
    for (const { id } of manifest.installed) {
      const { preview } = await request({
        action: 'themePreview',
        id,
        generation: manifest.generation,
      })
      restored.previews[id] = await snapshot(preview, id)
    }
    // The library opens on the restored profile. Reopen it with the other
    // launch language so screenshots use the real localized option labels.
    const zh = await openProfile(profile, undefined, 'zh-CN')
    const state = await zh.request({ action: 'themeState', icons })
    restored.zhOptions = Object.fromEntries(
      state.manifest.installed.map(({ id, options }) => [id, options]),
    )
    const payload = JSON.stringify({ builtin, glass, retro, restored })
    if (payload.includes(profile) || payload.includes('assets/'))
      throw new Error('Unprojected theme path')
    await writeFile(join(output, 'visual-themes.json'), payload)
  } finally {
    await rm(profile, { recursive: true, force: true })
  }
}
