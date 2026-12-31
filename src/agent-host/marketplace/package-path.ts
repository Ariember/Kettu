// Path validation and file entry shape for package trees inside archives and publish staging.

/** A file of a package, by its relative POSIX path inside the package. */
export interface PackageFile {
  path: string
  data: Buffer
  mode: number
}

const WINDOWS_RESERVED = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i

/** Whether a relative POSIX path stays inside a package on every operating system. */
export function safePackagePath(file: string): boolean {
  if (file.length === 0 || file.length > 512) return false
  if (/[\\:*?"<>|]/.test(file) || /\p{Cc}/u.test(file)) return false
  return file
    .split('/')
    .every(
      (part) =>
        part !== '' &&
        part !== '.' &&
        part !== '..' &&
        !/[. ]$/.test(part) &&
        !WINDOWS_RESERVED.test(part),
    )
}
