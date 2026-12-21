// @ts-check
// Pinned upstream distribution shared by the installer and offline GPUI packager.
export const VERSION = '0.79.3'
export const RELEASE = `https://github.com/trycua/cua/releases/download/cua-driver-rs-v${VERSION}`
/** The commit the release's tag names, for its license files. */
const COMMIT = 'eef1c31fdd28bd0d842539c8e2a903ccd8b0619c'
const SOURCE = `https://raw.githubusercontent.com/trycua/cua/${COMMIT}`

/** @type {Record<string, { asset: string, sha256: string, lipo?: string }>} */
export const PROGRAMS = {
  // One universal program for both Mac architectures, cut down to the target's.
  'darwin-arm64': {
    asset: `cua-driver-rs-${VERSION}-darwin-universal-binary.tar.gz`,
    sha256: '0988f1818c5c0f1be0cb559123842f2721e19a8af76c01ec3bd7a3472c6a44e8',
    lipo: 'arm64',
  },
  'darwin-x64': {
    asset: `cua-driver-rs-${VERSION}-darwin-universal-binary.tar.gz`,
    sha256: '0988f1818c5c0f1be0cb559123842f2721e19a8af76c01ec3bd7a3472c6a44e8',
    lipo: 'x86_64',
  },
  'linux-x64': {
    asset: `cua-driver-rs-${VERSION}-linux-x86_64-binary.tar.gz`,
    sha256: '31b8f9d647087e6e6902b486f742610f17c8776c817e365085ddf71525389bb0',
  },
  'linux-arm64': {
    asset: `cua-driver-rs-${VERSION}-linux-arm64-binary.tar.gz`,
    sha256: 'eaf1479eb9804438527b3f0d614f5dd3b42fc2bce2946177081a31de293334d4',
  },
  'win32-x64': {
    asset: `cua-driver-rs-${VERSION}-windows-x86_64-binary.zip`,
    sha256: '667966bce189e6fe86032096f5a632bdc05508064a04062476e77a15aa01c10d',
  },
  'win32-arm64': {
    asset: `cua-driver-rs-${VERSION}-windows-arm64-binary.zip`,
    sha256: 'a8d774c838ab3aae1858012cc6c5e22884d52e145801f28f1aa8b15b192bf508',
  },
}

export const NOTICES = [
  {
    url: `${SOURCE}/LICENSE.md`,
    file: 'LICENSE.md',
    sha256: 'c0779290c1d4783169aa3dbfb55feb505e563ef8a004bbf55298ceffcfbda8d9',
  },
  {
    url: `${SOURCE}/libs/cua-driver/rust/THIRD_PARTY_NOTICES.md`,
    file: 'THIRD_PARTY_NOTICES.md',
    sha256: '86c61ad1c9e8067994e6df89e50497dd70b83e8a82fd6d43b2e197814f4bd6fc',
  },
]
