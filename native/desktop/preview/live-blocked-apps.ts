import {
  isComputerApp,
  normalizeComputerApp,
  sameComputerAppId,
  type ComputerApp,
} from '@shared/computer-use'
import { PreviewError } from './protocol'

// An app block covers all installations of this executable. Do not accept paths
// or allow clients to supply the rest of the host's list.
export function addAppBlock(apps: ComputerApp[], id: unknown, name: unknown): ComputerApp[] {
  const app = { id, name }
  if (!isComputerApp(app) || /[\p{Cc}\p{Cf}\p{Cs}:/\\]/u.test(app.id))
    throw new PreviewError('invalid_request')
  if (apps.some((item) => sameComputerAppId(item.id, app.id))) throw new PreviewError('conflict')
  return [...apps, normalizeComputerApp(app)]
}

export function removeAppBlock(apps: ComputerApp[], id: unknown): ComputerApp[] {
  if (typeof id !== 'string' || !id.trim() || id.length > 512)
    throw new PreviewError('invalid_request')
  const next = apps.filter((item) => !sameComputerAppId(item.id, id))
  if (next.length === apps.length) throw new PreviewError('not_found')
  return next
}
