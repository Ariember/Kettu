// Public Marketplace recalls are matched locally against installed native components.

/** A text the list carries in both languages. */
export interface PluginRecallText {
  en: string
  'zh-CN': string
}

export interface PluginRecall {
  id: string
  /** The Marketplace listing it names, by its id; a native plugin by its own id. */
  listingId?: string
  /** The versions it covers, as a semver range; every version without one. */
  versions?: string
  /** `https://github.com/<owner>/<repo>` in lower case: whatever was installed from there. */
  repository?: string
  /** SHA-256 fingerprints from the recall feed. */
  fingerprints?: string[]
  reason: PluginRecallText
  /** What the user should do; Kettu has a default without it. */
  advice?: PluginRecallText
  recalledAt: number
}

export interface PluginRecallList {
  version: 1
  updatedAt: number
  recalls: PluginRecall[]
}

/** A recall that names an installed plugin, as clients show it. */
export interface PluginRecallNotice {
  id: string
  reason: PluginRecallText
  advice?: PluginRecallText
  recalledAt: number
}

/** A recall on an installed plugin, and what became of the plugin. */
export interface PluginRecallState extends PluginRecallNotice {
  /** Off because of it; false once the user turned the plugin back on knowing the risk. */
  stopped: boolean
  /** Its program could not be stopped, so it may still run; Kettu tries again. */
  stopFailed?: boolean
}

export function recallText(text: PluginRecallText, language: string): string {
  return language.startsWith('zh') ? text['zh-CN'] : text.en
}

/** `https://github.com/<owner>/<repo>` in lower case for any address in it, or null elsewhere. */
export function repositoryAddress(url: string): string | null {
  const match = /^https:\/\/github\.com\/([\w.-]+)\/([\w.-]+?)(?:\.git)?(?:[/?#]|$)/i.exec(url)
  return match ? `https://github.com/${match[1]}/${match[2]}`.toLowerCase() : null
}

export const FINGERPRINT = /^[0-9a-f]{64}$/

export const PLUGIN_REPORT_CATEGORIES = [
  'steals_data',
  'malicious',
  'not_as_described',
  'broken',
  'infringing',
  'other',
] as const
export type PluginReportCategory = (typeof PLUGIN_REPORT_CATEGORIES)[number]

export function isPluginReportCategory(value: unknown): value is PluginReportCategory {
  return PLUGIN_REPORT_CATEGORIES.includes(value as PluginReportCategory)
}

/** The most a report says in the user's own words. */
export const PLUGIN_REPORT_REASON_CHARS = 2_000
