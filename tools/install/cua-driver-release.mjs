// @ts-check
// Pinned upstream distribution shared by the installer and offline GPUI packager.
export const VERSION = '0.38.0'
export const RELEASE = `https://github.com/trycua/cua/releases/download/cua-driver-rs-v${VERSION}`
/** The commit the release's tag names, for its license files. */
const COMMIT = '85e2b1318bd77ccf3cfa88ccdf875a4bb7eaed19'
const SOURCE = `https://raw.githubusercontent.com/trycua/cua/${COMMIT}`

/** @type {Record<string, { asset: string, sha256: string, lipo?: string }>} */
export const PROGRAMS = {
  // One universal program for both Mac architectures, cut down to the target's.
  'darwin-arm64': {
    asset: `cua-driver-rs-${VERSION}-darwin-universal-binary.tar.gz`,
    sha256: '2bb8dc4a7e69185ffd04c4a9c0eab590bd2c54b72c2c1be13ab675be4f487732',
    lipo: 'arm64',
  },
  'darwin-x64': {
    asset: `cua-driver-rs-${VERSION}-darwin-universal-binary.tar.gz`,
    sha256: '2bb8dc4a7e69185ffd04c4a9c0eab590bd2c54b72c2c1be13ab675be4f487732',
    lipo: 'x86_64',
  },
  'linux-x64': {
    asset: `cua-driver-rs-${VERSION}-linux-x86_64-binary.tar.gz`,
    sha256: '31ab9709dd91ce73677e49b9f3e75c6f0d3e4d9625c286c9e58262bfbea698dd',
  },
  'linux-arm64': {
    asset: `cua-driver-rs-${VERSION}-linux-arm64-binary.tar.gz`,
    sha256: '80c9ae66bc7322052dd426c6133c96086b33894bf06c972bca8215384400b33d',
  },
  'win32-x64': {
    asset: `cua-driver-rs-${VERSION}-windows-x86_64-binary.zip`,
    sha256: '5edaa74d0afa1b55a9668dbc4f32736507bd2bd4d75b18ca1dc8881bb12402b5',
  },
  'win32-arm64': {
    asset: `cua-driver-rs-${VERSION}-windows-arm64-binary.zip`,
    sha256: 'd25c8ebfffb34e4c095ea170baf47b87c35dc0d1116f42e46b39df2bcbff8700',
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
    sha256: '82470c85cb48dd084fccbf192d4a9f0b9d0afe614ab9b63e0fceac0eb315f412',
  },
]
