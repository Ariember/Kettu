// Adapted from https://github.com/KettuAI/Kettu/blob/b25fc8f83/src/main/proxy.ts (AGPL-3.0-only).
import type { Platform } from '@shared/platform'
import type { ProxySettings } from '@shared/settings'
import { getEnv } from '../agent-host/find-command'

/** The account fetch transport cannot authenticate a SOCKS proxy. Never expose the URL. */
export function detectUnsupportedSocksProxyAuth(
  proxy: ProxySettings,
  env: NodeJS.ProcessEnv,
  platform: Platform,
): boolean {
  if (proxy.mode === 'off') return false
  const values =
    proxy.mode === 'custom'
      ? [proxy.url]
      : ['HTTPS_PROXY', 'HTTP_PROXY', 'ALL_PROXY'].map(
          (name) =>
            getEnv(env, name, platform)?.trim() || getEnv(env, name.toLowerCase(), platform),
        )
  return values.some((value) => {
    const url = value && URL.parse(value.trim())
    return Boolean(
      url &&
      url.hostname &&
      /^socks(?:4a?|5h?)?:$/.test(url.protocol) &&
      url.port !== '0' &&
      (url.username || url.password),
    )
  })
}
