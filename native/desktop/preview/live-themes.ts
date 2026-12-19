// The local desktop owns its theme directory. Preserve ThemeStore's directory,
// source and tweak validation without giving a renderer access to a general
// filesystem API or executing a theme stylesheet.
import { lstat } from 'node:fs/promises'
import { join, isAbsolute } from 'node:path'
import type { HostThemeSummary, ThemeCallAnswer } from '@shared/host-control'
import { LISTING_ID, VERSION } from '@shared/market-publish'
import { emptyThemeTweak } from '@shared/theme-tweaks'
import {
  BUILTIN_THEME_ID,
  THEME_ID,
  THEME_MIX_PARTS,
  themeHasMixPart,
  type ThemeInstallResult,
  type ThemeMarketplaceInstallResult,
  type ThemeMix,
} from '@shared/themes'
import {
  readPluginThemes,
  readThemeFolder,
  readThemeSources,
  readThemeTweaksFolder,
  ThemeStore,
  type ThemeMarketClient,
} from '../../../src/host-services/themes'
import type { LiveSettings } from './live-settings'
import type { ThemeAssets } from './live-theme-assets'
import { editTheme } from './live-theme-edit'
import { revealLocalPath } from './live-file-actions'
import { ThemeCssDraft } from './live-theme-css'
import { themeFile } from './live-theme-colors'
import { projectNativeThemes } from './live-theme-projection'
import { ThemePackages, packageActions, type ThemePackageContext } from './live-theme-package'
import { PreviewError } from './protocol'

const actions = [
  ...packageActions,
  'themeCssOpen',
  'themeCssSave',
  'themePreview',
  'themePreviewAssets',
  'themeExport',
  'themeReveal',
  'themeExitSafeMode',
  'themeChoose',
  'themeMix',
  'themeOptions',
  'themeEdit',
  'themePicture',
  'themeReset',
  'themeInstall',
  'themeReplace',
  'themeRemove',
]
export function isThemeAction(action: unknown): boolean {
  return (
    typeof action === 'string' &&
    (action === 'themeState' || action === 'themeAssets' || actions.includes(action))
  )
}

function only(data: Record<string, unknown>, keys: readonly string[]) {
  if (Object.keys(data).some((k) => k !== 'action' && !keys.includes(k)))
    throw new PreviewError('unexpected_field')
}

function installedId(store: ThemeStore, input: unknown): string {
  if (typeof input !== 'string' || !THEME_ID.test(input)) throw new PreviewError('invalid_request')
  if (input !== BUILTIN_THEME_ID && !store.themeById(input)) throw new PreviewError('not_found')
  return input
}

function projectedMix(store: ThemeStore, mix: ThemeMix, part: unknown, choice: unknown): ThemeMix {
  if (part === 'themeIcons') {
    if (typeof choice !== 'boolean') throw new PreviewError('invalid_request')
    return { ...mix, appIcon: choice, trayIcon: choice }
  }
  if (part === 'appIcon' || part === 'trayIcon') {
    if (typeof choice !== 'boolean') throw new PreviewError('invalid_request')
    return { ...mix, [part]: choice }
  }
  const key = THEME_MIX_PARTS.find((id) => part === id)
  if (!key) throw new PreviewError('invalid_request')
  const next = { ...mix }
  if (choice === 'theme') delete next[key]
  else if (choice === 'builtin' || choice === BUILTIN_THEME_ID) next[key] = 'builtin'
  else {
    const id = installedId(store, choice)
    const value = store.effectiveTheme(id)
    if (!value || !themeHasMixPart(value, key)) throw new PreviewError('operation_restricted')
    next[key] = id
  }
  return next
}

type Settings = Pick<LiveSettings, 'snapshot' | 'locale' | 'applyExternalPatch'>

export class LiveThemes {
  private store?: ThemeStore
  private market?: ThemeMarketClient
  private generation = 0
  private changes = 0
  private readonly listeners = new Set<() => void>()
  private assets?: ThemeAssets
  private preview?: { id: string; assets: ThemeAssets }
  private readonly packages = new ThemePackages()
  private readonly css = new ThemeCssDraft()
  private iconNames: string[] = []
  private select?: string
  private queue: Promise<unknown> = Promise.resolve()

  constructor(
    private readonly profile: string,
    private readonly settings: Settings,
  ) {}

  bindMarket(market: ThemeMarketClient) {
    this.market = market
  }

  private serial<T>(operation: () => Promise<T>): Promise<T> {
    const next = this.queue.then(operation, operation)
    this.queue = next.then(
      () => undefined,
      () => undefined,
    )
    return next
  }

  private async open(refresh = false) {
    if (!this.store) {
      const dir = join(this.profile, 'themes')
      const tweaksDir = join(this.profile, 'theme-tweaks')
      const sourcesFile = join(this.profile, 'theme-sources.json')
      const pluginFile = join(this.profile, 'plugin-themes.json')
      const [folder, plugin, sources] = await Promise.all([
        readThemeFolder(dir),
        readPluginThemes(pluginFile),
        readThemeSources(sourcesFile),
      ])
      const initialTweaks = await readThemeTweaksFolder(
        tweaksDir,
        (id) =>
          folder.installed.find((item) => item.id === id) ??
          plugin.installed.find((item) => item.id === id) ??
          null,
      )
      this.store = new ThemeStore(
        folder,
        sources,
        plugin,
        this.settings.snapshot().appearance.colorTheme,
        {
          dir,
          sourcesFile,
          pluginFile,
          tweaksDir,
          initialTweaks,
          market: this.market,
          select: (id) => {
            this.select = id
          },
          changed: () => {
            this.assets = undefined
            this.changes++
          },
        },
      )
    } else if (refresh) {
      await this.store.refresh()
    }
    this.reconcileChoice(this.store, this.settings.snapshot().appearance.colorTheme)
    return this.store
  }

  private reconcileChoice(store: ThemeStore, id: string): void {
    // ThemeStore.choose exits recovery even if the id did not change. Passive
    // refreshes and config sync must not reapply a theme behind the user's back.
    if (store.chosenId() === id) return
    const safe = store.safeMode()
    store.choose(id)
    if (safe?.active) store.setSafeMode(safe)
  }

  listen(listener: () => void): () => void {
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  // Trusted config-sync code only. Keep folder edits serialized with desktop
  // operations, including the automatic switch back after removing a theme.
  withSyncStore<T>(work: (store: ThemeStore) => Promise<T>): Promise<T> {
    return this.serial(async () => {
      const before = this.changes
      const store = await this.open(true)
      this.select = undefined
      try {
        return await work(store)
      } finally {
        try {
          const selected = this.select
          this.select = undefined
          if (selected !== undefined) {
            await this.settings.applyExternalPatch({ appearance: { colorTheme: selected } })
            this.reconcileChoice(store, selected)
          }
        } finally {
          if (this.changes !== before) for (const listener of this.listeners) listener()
        }
      }
    })
  }

  summaryForUpdates() {
    return this.serial(async () => {
      const store = await this.open()
      const { installed } = store.state()
      return installed.map(({ id, theme, marketplace }) => ({
        id,
        name: theme.name,
        marketplace: marketplace && {
          listingId: marketplace.listingId,
          version: marketplace.version,
        },
      }))
    })
  }

  list(): Promise<ThemeCallAnswer> {
    return this.serial(async () => {
      const store = await this.open(true)
      const chosen = store.chosenId()
      const themes: HostThemeSummary[] = [
        {
          id: BUILTIN_THEME_ID,
          name: 'Kettu',
          active: chosen === BUILTIN_THEME_ID,
          source: 'builtin',
        },
        ...store.state().installed.map((item): HostThemeSummary => ({
          id: item.id,
          name: item.theme.name,
          active: chosen === item.id,
          source: item.plugin
            ? 'plugin'
            : item.marketplace
              ? 'marketplace'
              : item.github
                ? 'github'
                : 'file',
        })),
      ]
      return { result: { kind: 'list', chosen, themes } }
    })
  }

  private async project(store: ThemeStore) {
    const appearance = this.settings.snapshot().appearance
    this.reconcileChoice(store, appearance.colorTheme)
    const result = await projectNativeThemes(
      store,
      appearance,
      this.settings.locale(),
      this.iconNames,
      this.generation + 1,
    )
    this.packages.clear()
    this.generation = result.manifest.generation
    this.assets = result.assets
    this.preview = undefined
    return { manifest: result.manifest }
  }

  handle(data: Record<string, unknown>, host?: ThemePackageContext): Promise<unknown> {
    return this.serial(async () => {
      try {
        return await this.run(data, host)
      } catch (error) {
        if (error instanceof PreviewError) throw error
        throw new PreviewError('request_failed')
      }
    })
  }

  private async run(data: Record<string, unknown>, host?: ThemePackageContext): Promise<unknown> {
    const { action } = data
    if (action === 'themeState') {
      only(data, ['icons', 'safeMode'])
      const reason = data.safeMode
      if (reason !== undefined && reason !== 'flag' && reason !== 'shortcut')
        throw new PreviewError('invalid_request')
      if (data.icons !== undefined) {
        if (
          !Array.isArray(data.icons) ||
          data.icons.length > 4096 ||
          data.icons.some((item) => typeof item !== 'string' || !/^[A-Za-z0-9]{1,96}$/.test(item))
        )
          throw new PreviewError('invalid_request')
        this.iconNames = [...new Set<string>(data.icons)]
      }
      const store = await this.open(true)
      if (reason) {
        this.css.clear()
        store.setSafeMode({ active: true, reason })
      }
      return this.project(store)
    }
    if (
      !this.store ||
      !this.assets ||
      data.generation !== this.generation ||
      this.store.chosenId() !== this.settings.snapshot().appearance.colorTheme
    ) {
      throw new PreviewError('conflict')
    }
    const store = this.store
    if (action === 'themeAssets') {
      only(data, ['generation', 'offset'])
      if (typeof data.offset !== 'number') throw new PreviewError('invalid_request')
      return { generation: this.generation, ...(await this.assets.page(store, data.offset)) }
    }
    if (typeof action !== 'string' || !actions.includes(action))
      throw new PreviewError('invalid_request')
    if (store.isSafeMode() !== (action === 'themeExitSafeMode'))
      throw new PreviewError('operation_restricted')
    if (packageActions.includes(action)) {
      return this.packages.run(store, data, installedId(store, data.id), host)
    }
    const fields = (...keys: string[]) => only(data, ['generation', ...keys])
    if (action === 'themeCssOpen') {
      fields('id')
      return this.css.open(store, installedId(store, data.id))
    }
    if (action === 'themeCssSave') {
      fields('id', 'revision', 'cssText')
      const saved = await this.css.save(
        store,
        installedId(store, data.id),
        data.revision,
        data.cssText,
      )
      if ('cssIssue' in saved) return saved
      return { ...saved, ...(await this.project(store)) }
    }
    if (action === 'themePreview') {
      fields('id')
      const id = installedId(store, data.id)
      const result = await projectNativeThemes(
        store,
        this.settings.snapshot().appearance,
        this.settings.locale(),
        [],
        this.generation,
        id,
      )
      this.preview = { id, assets: result.assets }
      return { preview: result.manifest }
    }
    if (action === 'themePreviewAssets') {
      fields('id', 'offset')
      const id = installedId(store, data.id)
      if (typeof data.offset !== 'number') throw new PreviewError('invalid_request')
      if (!this.preview || this.preview.id !== id) throw new PreviewError('conflict')
      return {
        generation: this.generation,
        ...(await this.preview.assets.page(store, data.offset)),
      }
    }
    this.select = undefined
    let result: ThemeInstallResult | ThemeMarketplaceInstallResult | undefined
    switch (action) {
      case 'themeReveal': {
        fields('id', 'confirmed')
        const id = installedId(store, data.id)
        if (
          data.confirmed !== true ||
          id === BUILTIN_THEME_ID ||
          store.state().installed.some((item) => item.id === id && item.plugin)
        ) {
          throw new PreviewError('operation_restricted')
        }
        // Resolve solely against the local store. Highlight the entry in its
        // parent directory, including when the installed theme is a folder.
        const target = store.fileOf(id)
        const info = await lstat(target)
        if (info.isSymbolicLink() || (!info.isDirectory() && !info.isFile())) {
          throw new PreviewError('operation_restricted')
        }
        if (!(await revealLocalPath(target, false))) throw new PreviewError('request_failed')
        return { revealed: true }
      }
      case 'themeExport': {
        fields('id')
        const id = installedId(store, data.id)
        const value = store.effectiveTheme(id)
        // The effective built-in theme is named Kettu when tweaked. That id is
        // reserved, so export its overrides under the usual editable name.
        const text = themeFile(
          id === BUILTIN_THEME_ID && value ? { ...value, name: 'My Theme' } : value,
        )
        try {
          return { exported: { name: store.exportName(text), text } }
        } catch {
          throw new PreviewError('invalid_request')
        }
      }
      case 'themeExitSafeMode': {
        fields('keepBuiltin')
        if (typeof data.keepBuiltin !== 'boolean') throw new PreviewError('invalid_request')
        if (data.keepBuiltin) {
          try {
            await this.settings.applyExternalPatch({ appearance: { colorTheme: BUILTIN_THEME_ID } })
          } catch {
            return { issue: 'preference' }
          }
          store.choose(BUILTIN_THEME_ID)
        }
        store.setSafeMode(null)
        break
      }
      case 'themeChoose': {
        fields('id')
        this.select = installedId(store, data.id)
        break
      }
      case 'themeMix': {
        fields('part', 'choice')
        const mix = projectedMix(
          store,
          this.settings.snapshot().appearance.themeMix,
          data.part,
          data.choice,
        )
        await this.settings.applyExternalPatch({ appearance: { themeMix: mix } })
        break
      }
      case 'themeEdit':
      case 'themePicture': {
        if (action === 'themePicture') fields('id', 'mode', 'region', 'path', 'confirmed')
        else fields('id', 'mode', 'region', 'field', 'value')
        const id = installedId(store, data.id)
        await editTheme(store, id, action === 'themePicture' ? { ...data, field: 'picture' } : data)
        break
      }
      case 'themeOptions': {
        fields('id', 'option', 'value')
        const id = installedId(store, data.id)
        const option = store.themeById(id)?.theme.options?.find((o) => o.id === data.option)
        const value = data.value
        if (
          !option ||
          !(typeof value === 'boolean' || typeof value === 'string' || typeof value === 'number') ||
          (option.type === 'toggle' && typeof value !== 'boolean') ||
          (option.type === 'range' &&
            (typeof value !== 'number' ||
              !Number.isFinite(value) ||
              value < option.min ||
              value > option.max)) ||
          (option.type === 'choice' && !option.choices.some((c) => c.value === value))
        )
          throw new PreviewError('invalid_request')
        const tweak = structuredClone(store.state().tweaks?.[id]?.tweak ?? emptyThemeTweak())
        const options = { ...tweak.options }
        if (value === option.default) delete options[option.id]
        else options[option.id] = value
        tweak.options = options
        if (!(await store.setTweak(id, { tweak })).ok) throw new PreviewError('invalid_request')
        break
      }
      case 'themeReset': {
        fields('id', 'confirmed')
        if (data.confirmed !== true) throw new PreviewError('invalid_request')
        await store.clearTweak(installedId(store, data.id))
        break
      }
      case 'themeRemove': {
        fields('id', 'confirmed')
        const id = installedId(store, data.id)
        if (data.confirmed !== true || id === BUILTIN_THEME_ID || store.themeById(id)?.plugin)
          throw new PreviewError('operation_restricted')
        await store.remove(id)
        break
      }
      case 'themeInstall': {
        if (data.confirmed !== true) throw new PreviewError('invalid_request')
        if (data.listingId !== undefined) {
          fields('listingId', 'confirmed', 'update', 'use', 'reviewed')
          if (
            typeof data.listingId !== 'string' ||
            !LISTING_ID.test(data.listingId) ||
            (data.update !== undefined && typeof data.update !== 'boolean') ||
            (data.use !== undefined && typeof data.use !== 'boolean') ||
            (data.update === true && data.use === true)
          )
            throw new PreviewError('invalid_request')
          const review = data.reviewed
          let reviewed: { installed: string; offered: string } | undefined
          if (review !== undefined) {
            if (
              data.update !== true ||
              !review ||
              typeof review !== 'object' ||
              Array.isArray(review) ||
              Object.keys(review).length !== 2 ||
              !('installed' in review) ||
              !('offered' in review) ||
              typeof review.installed !== 'string' ||
              typeof review.offered !== 'string' ||
              !VERSION.test(review.installed) ||
              !VERSION.test(review.offered) ||
              review.installed === review.offered
            )
              throw new PreviewError('invalid_request')
            reviewed = { installed: review.installed, offered: review.offered }
          }
          result = await store.installMarketplace(data.listingId, {
            update: data.update === true,
            use: data.use === true,
            reviewed,
          })
        } else {
          fields('path', 'confirmed')
          if (
            typeof data.path !== 'string' ||
            !isAbsolute(data.path) ||
            data.path.length > 32768 ||
            data.path.includes('\0')
          )
            throw new PreviewError('invalid_request')
          result = await store.installLocalPath(data.path)
        }
        break
      }
      case 'themeReplace': {
        fields('token', 'confirmed')
        if (
          data.confirmed !== true ||
          typeof data.token !== 'string' ||
          !/^[0-9A-Fa-f-]{36}$/.test(data.token)
        )
          throw new PreviewError('invalid_request')
        result = await store.replace(data.token)
        break
      }
    }
    if (action === 'themeRemove' || action === 'themeReset' || result?.status === 'installed')
      this.css.clear()
    if (result?.status === 'failed') return { issue: result.error.code }
    if (result?.status === 'conflict')
      return {
        replace: { token: result.token, name: result.name, installedName: result.installedName },
      }
    let issue: string | undefined
    if (this.select !== undefined) {
      try {
        await this.settings.applyExternalPatch({ appearance: { colorTheme: this.select } })
      } catch {
        // Installation/removal can succeed before the preference save fails.
        // Reconcile to the actual setting rather than claiming it was changed.
        issue = 'preference'
      } finally {
        this.select = undefined
      }
    }
    return { ...(await this.project(store)), ...(issue ? { issue } : {}) }
  }
}
