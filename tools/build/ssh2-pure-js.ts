// Strips ssh2's optional native addons (`cpu-features` and `sshcrypto.node`) during bundling so
// the Node hosts and daemon can run the same JavaScript on all supported platforms.

import type { Plugin } from 'vite'

const VIRTUAL_ID = '\0kettu:ssh2-optional-native'

export function ssh2PureJs(): Plugin {
  return {
    name: 'kettu:ssh2-pure-js',
    enforce: 'pre',
    resolveId(id) {
      if (id === 'cpu-features' || id.endsWith('/sshcrypto.node')) {
        return VIRTUAL_ID
      }
      return null
    },
    load(id) {
      if (id === VIRTUAL_ID) {
        return "throw new Error('Optional ssh2 native addon disabled in pure-JS bundle')\n"
      }
      return null
    },
  }
}
