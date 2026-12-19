export type DevicePackageKind = 'program' | 'dependency'

export type DevicePackageUnavailableReason =
  'missing_package' | 'missing_dependency' | 'missing_entry'

export type DeviceHelperName = 'scrcpy-server' | 'kettu-ios-device' | 'kettu-ios-usb-capture'

export type DeviceHelperSkipReason = 'missing' | 'not_file' | 'invalid_hash' | 'invalid_binary'

export interface PlatformDevicePackages {
  required: string[]
  optional: string[]
}

export interface PinnedScrcpy {
  version: string
  sha256: string
}

export interface ResolvedDevicePackage {
  name: string
  dir: string
  version: string
  kind: DevicePackageKind
}

export interface DevicePackagesResolution {
  available: boolean
  reason: DevicePackageUnavailableReason | null
  warnings: string[]
  packages: ResolvedDevicePackage[]
  noticePackages: string[]
}

export interface ResolveDevicePackagesOptions {
  root: string
  platform?: NodeJS.Platform
  arch?: string
}

export interface ResolvedDeviceHelper {
  name: DeviceHelperName
  path: string
  kind: 'scrcpy' | 'ios-helper'
  version: string | null
  sha256: string | null
}

export interface SkippedDeviceHelper {
  name: DeviceHelperName
  reason: DeviceHelperSkipReason
  warning: string
}

export interface DeviceHelpersResolution {
  helpersDir: string
  scrcpy: PinnedScrcpy
  verified: ResolvedDeviceHelper[]
  skipped: SkippedDeviceHelper[]
  warnings: string[]
}

export interface ResolveDeviceHelpersOptions {
  root: string
  helpersDir?: string
  platform?: NodeJS.Platform
  arch?: string
}

export interface DeviceHelperNotice {
  name: string
  version: string
  license: string | null
  files: { name: string; text: string }[]
  lines: string[]
}

export interface CopyDevicesOptions extends ResolveDeviceHelpersOptions {
  warn?: (message: string) => void
}

export interface CopyDevicesResult {
  packages: string[]
  helpers: string[]
  missingHelpers: string[]
  skippedHelpers: SkippedDeviceHelper[]
  warnings: string[]
}

export function platformDevicePackages(
  platform?: NodeJS.Platform,
  arch?: string,
): PlatformDevicePackages

export function platformDeviceHelpers(platform?: NodeJS.Platform): DeviceHelperName[]

export function readPinnedScrcpy(root: string): PinnedScrcpy

export function resolveDevicePackages(
  options: ResolveDevicePackagesOptions,
): DevicePackagesResolution

export function resolveDeviceHelpers(options: ResolveDeviceHelpersOptions): DeviceHelpersResolution

export function deviceHelperNotices(options: ResolveDeviceHelpersOptions): DeviceHelperNotice[]

export function copyDevices(
  runtimeDir: string,
  options: CopyDevicesOptions,
): Promise<CopyDevicesResult>
