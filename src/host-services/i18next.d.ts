// Node-only namespaces extend the shared i18next resource map.

import 'i18next'
import type host from '@shared/locales/en/host.json'
import type island from '@shared/locales/en/island.json'
import type main from '@shared/locales/en/main.json'

declare module 'i18next' {
  interface ResourceNamespaceMap {
    host: typeof host
    island: typeof island
    main: typeof main
  }
}
