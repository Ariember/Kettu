// Sanitized subprocess environment: keeps ordinary terminal variables and strips credentials,
// Kettu/Electron internal variables, and proxy sign-in details.

import type { Env } from '../find-command'
import { secretKind } from '../memory/secrets'

/** Kettu's own variables, Electron's, and Git settings that can carry headers or helpers. */
const OWN_NAME = /^(?:KETTU_|ELECTRON_|GIT_CONFIG_(?:COUNT|PARAMETERS|KEY_|VALUE_))/i

/** Words that mark a variable name as a credential. */
const SECRET_WORD =
  /token|secret|passwo?r?d|passphrase|credential|api[_-]?key|private[_-]?key|access[_-]?key|session[_-]?key|authorization/i
/** Whole-segment credential tokens that can also appear inside ordinary words. */
const SECRET_SEGMENT =
  /(?:^|[^A-Za-z])(?:KEYS?|PASS|PWD|PW|AUTH|OAUTH|PAT|JWT|BEARER|COOKIES?|CREDS?|SIGNATURE|DSN)(?=$|[^A-Za-z])/i
/** Whole configurations and headers that often carry a provider key alongside other fields. */
const CARRIER_NAME = /_HEADERS$|_CONFIG_CONTENT$|_CONNECTION_STRING$|^NPM_CONFIG_\/\//i

/** Names that match the patterns above yet hold paths or sockets rather than secrets. */
const KEPT_NAME = /^(?:PWD|OLDPWD|SSH_AUTH_SOCK|SSH_ASKPASS|GIT_ASKPASS|SUDO_ASKPASS|XAUTHORITY)$/i

const PROXY_NAME = /^(?:https?|all|ftp|socks)_proxy$/i
/** Proxy sign-in (`user:password@`) or token in the authority part of a URL. */
const SIGN_IN = /^([a-z][a-z0-9+.-]*:\/\/)[^/?#@\s]*@/i
const SECRET_VALUE =
  /^(?:Bearer|Basic)\s+\S{8,}|\bsk-[A-Za-z0-9_-]{16,}|\bAKIA[0-9A-Z]{16}\b|[?&](?:token|key|api_?key|access_token|auth|secret|password|sig)=[^&\s]{6,}/i

/** Whether an environment variable is, or may be, a credential. */
export function isSecretVariable(name: string, value: string): boolean {
  if (KEPT_NAME.test(name)) return false
  if (SECRET_WORD.test(name) || SECRET_SEGMENT.test(name) || CARRIER_NAME.test(name)) return true
  return SIGN_IN.test(value) || SECRET_VALUE.test(value) || secretKind(value) !== null
}

/** Returns `base` without Kettu/Electron variables, credentials, or proxy sign-ins. */
export function programEnv(base: Env): Env {
  const out: Env = {}
  for (const [name, value] of Object.entries(base)) {
    if (value === undefined || OWN_NAME.test(name)) continue
    if (PROXY_NAME.test(name)) {
      out[name] = value.replace(SIGN_IN, '$1')
      continue
    }
    if (!isSecretVariable(name, value)) out[name] = value
  }
  return out
}
