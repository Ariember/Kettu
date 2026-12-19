export type PeerPackageKind = 'loader' | 'dependency' | 'addon'

export type PeerUnavailableReason =
  'unsupported_platform' | 'missing_package' | 'missing_dependency' | 'missing_addon'

export interface ResolvedPeerPackage {
  name: string
  dir: string
  version: string
  kind: PeerPackageKind
}

export interface PeerResolution {
  available: boolean
  reason: PeerUnavailableReason | null
  warning: string | null
  packages: ResolvedPeerPackage[]
}

export interface ResolvePeerPackagesOptions {
  root: string
  platform?: NodeJS.Platform
  arch?: string
}

export interface CopyPeersOptions extends ResolvePeerPackagesOptions {
  warn?: (message: string) => void
}

export interface CopyPeersResult {
  copied: boolean
  reason: PeerUnavailableReason | null
  warning: string | null
  packages: string[]
}

export function platformPeerAddons(platform?: NodeJS.Platform, arch?: string): string[]

export function resolvePeerPackages(options: ResolvePeerPackagesOptions): PeerResolution

export function copyPeers(runtimeDir: string, options: CopyPeersOptions): Promise<CopyPeersResult>
