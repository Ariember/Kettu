//! Noise `IK` and `IKpsk1` handshake and transport cipher wrappers backed by `snow`.

use std::fmt;
use std::sync::atomic::{Ordering, compiler_fence};

use snow::params::{DHChoice, NoiseParams};
use snow::resolvers::{CryptoResolver, DefaultResolver};

use super::{ChannelError, MAX_NOISE_MESSAGE};

/// X25519 key length in bytes.
pub const KEY_LEN: usize = 32;
/// Noise pre-shared key length in bytes.
pub const PSK_LEN: usize = 32;
/// Noise SHA-256 handshake hash length in bytes.
pub const HANDSHAKE_HASH_LEN: usize = 32;
/// AES-256-GCM authentication tag length in bytes.
pub const TAG_LEN: usize = 16;

/// Default Noise prologue binding both `IK` and `IKpsk1` handshakes to Kettu channel v1.
pub const DEFAULT_PROLOGUE: &[u8] = b"kettu-channel/1";

/// Noise prologue binding account-discovery handshakes separately from paired/code handshakes.
pub const DISCOVER_PROLOGUE: &[u8] = b"kettu-channel/1 discover";

// IK / IKpsk1 message 1 (`-> e, es, s, ss[, psk]`): 32 (e) + 48 (enc s) + 16 (payload tag).
const IK_MSG1_OVERHEAD: usize = KEY_LEN + KEY_LEN + TAG_LEN + TAG_LEN;
// IK / IKpsk1 message 2 (`<- e, ee, se`): 32 (e) + 16 (payload tag).
const IK_MSG2_OVERHEAD: usize = KEY_LEN + TAG_LEN;
// `psk1` places the pre-shared key token at the end of message 1.
const PSK1_LOCATION: u8 = 1;

/// Volatile zeroing to scrub sensitive byte slices before drop.
pub(super) fn zero_bytes(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: Volatile write to a valid mutable byte reference.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Supported Noise handshake patterns matching `src/shared/remote/noise.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoisePattern {
    /// Paired device handshake (`Noise_IK_25519_AESGCM_SHA256`).
    Ik,
    /// Pairing handshake with 32-byte pre-shared key (`Noise_IKpsk1_25519_AESGCM_SHA256`).
    IkPsk1,
}

impl NoisePattern {
    /// Returns the exact Noise Protocol Framework revision 34 protocol name.
    pub const fn protocol_name(self) -> &'static str {
        match self {
            Self::Ik => "Noise_IK_25519_AESGCM_SHA256",
            Self::IkPsk1 => "Noise_IKpsk1_25519_AESGCM_SHA256",
        }
    }

    /// Returns `true` when this pattern requires a 32-byte pre-shared key.
    pub const fn requires_psk(self) -> bool {
        matches!(self, Self::IkPsk1)
    }
}

/// Static X25519 key pair whose private key is scrubbed on drop and redacted from `Debug`.
pub struct StaticKeypair {
    private: [u8; KEY_LEN],
    public: [u8; KEY_LEN],
}

impl StaticKeypair {
    /// Generates a new X25519 static key pair using `snow`'s CSPRNG and Curve25519 backend.
    pub fn generate() -> Result<Self, ChannelError> {
        let params = parse_params(NoisePattern::Ik)?;
        let builder = snow::Builder::new(params);
        let mut kp = builder
            .generate_keypair()
            .map_err(|_| ChannelError::CryptoUnavailable)?;
        if kp.private.len() != KEY_LEN || kp.public.len() != KEY_LEN {
            zero_bytes(&mut kp.private);
            return Err(ChannelError::CryptoUnavailable);
        }
        let mut private = [0u8; KEY_LEN];
        let mut public = [0u8; KEY_LEN];
        private.copy_from_slice(&kp.private);
        public.copy_from_slice(&kp.public);
        zero_bytes(&mut kp.private);
        Ok(Self { private, public })
    }

    /// Imports an existing 32-byte X25519 private key and derives its public key via `snow`.
    pub fn from_private(mut private: [u8; KEY_LEN]) -> Result<Self, ChannelError> {
        let public = match derive_public_key(&private) {
            Ok(public) => public,
            Err(err) => {
                zero_bytes(&mut private);
                return Err(err);
            }
        };
        Ok(Self { private, public })
    }

    /// Imports a 32-byte X25519 private key slice and derives its public key via `snow`.
    pub fn from_private_slice(slice: &[u8]) -> Result<Self, ChannelError> {
        if slice.len() != KEY_LEN {
            return Err(ChannelError::InvalidConfig(
                "An X25519 private key is 32 bytes",
            ));
        }
        let mut private = [0u8; KEY_LEN];
        private.copy_from_slice(slice);
        Self::from_private(private)
    }

    /// Imports a key pair after verifying that `public` matches the derived X25519 public key.
    pub fn from_raw_parts(
        private: [u8; KEY_LEN],
        public: [u8; KEY_LEN],
    ) -> Result<Self, ChannelError> {
        let pair = Self::from_private(private)?;
        if pair.public != public {
            return Err(ChannelError::InvalidConfig(
                "Static public key does not match private key",
            ));
        }
        Ok(pair)
    }

    /// Returns the 32-byte X25519 public key.
    pub const fn public_key(&self) -> &[u8; KEY_LEN] {
        &self.public
    }

    pub(super) const fn private_bytes(&self) -> &[u8; KEY_LEN] {
        &self.private
    }
}

impl Drop for StaticKeypair {
    fn drop(&mut self) {
        zero_bytes(&mut self.private);
    }
}

impl fmt::Debug for StaticKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticKeypair")
            .field("public_len", &KEY_LEN)
            .field("private", &"<redacted>")
            .finish()
    }
}

/// 32-byte Noise `IKpsk1` pre-shared key scrubbed on drop and redacted from `Debug`.
pub struct Psk {
    bytes: [u8; PSK_LEN],
}

impl Psk {
    pub const fn new(bytes: [u8; PSK_LEN]) -> Self {
        Self { bytes }
    }

    pub fn from_slice(slice: &[u8]) -> Result<Self, ChannelError> {
        if slice.len() != PSK_LEN {
            return Err(ChannelError::InvalidConfig("A pre-shared key is 32 bytes"));
        }
        let mut bytes = [0u8; PSK_LEN];
        bytes.copy_from_slice(slice);
        Ok(Self { bytes })
    }

    pub(super) const fn as_bytes(&self) -> &[u8; PSK_LEN] {
        &self.bytes
    }
}

impl Drop for Psk {
    fn drop(&mut self) {
        zero_bytes(&mut self.bytes);
    }
}

impl fmt::Debug for Psk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Psk(<redacted>)")
    }
}

/// Configuration for the initiator side of an Oinas Noise handshake.
pub struct InitiatorConfig<'a> {
    pub pattern: NoisePattern,
    pub static_key: &'a StaticKeypair,
    pub remote_static_key: [u8; KEY_LEN],
    pub psk: Option<&'a Psk>,
    pub prologue: &'a [u8],
}

impl<'a> InitiatorConfig<'a> {
    /// Normal paired-device `Noise_IK_25519_AESGCM_SHA256` configuration with `DEFAULT_PROLOGUE`.
    pub const fn paired(static_key: &'a StaticKeypair, remote_static_key: [u8; KEY_LEN]) -> Self {
        Self {
            pattern: NoisePattern::Ik,
            static_key,
            remote_static_key,
            psk: None,
            prologue: DEFAULT_PROLOGUE,
        }
    }

    /// Pairing `Noise_IKpsk1_25519_AESGCM_SHA256` configuration with `DEFAULT_PROLOGUE`.
    pub const fn pairing(
        static_key: &'a StaticKeypair,
        remote_static_key: [u8; KEY_LEN],
        psk: &'a Psk,
    ) -> Self {
        Self {
            pattern: NoisePattern::IkPsk1,
            static_key,
            remote_static_key,
            psk: Some(psk),
            prologue: DEFAULT_PROLOGUE,
        }
    }

    /// Overrides the handshake prologue (for example `DISCOVER_PROLOGUE`).
    pub const fn with_prologue(mut self, prologue: &'a [u8]) -> Self {
        self.prologue = prologue;
        self
    }
}

impl fmt::Debug for InitiatorConfig<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InitiatorConfig")
            .field("pattern", &self.pattern)
            .field("has_psk", &self.psk.is_some())
            .field("prologue_len", &self.prologue.len())
            .finish()
    }
}

/// Configuration for the responder side of an Oinas Noise handshake.
pub struct ResponderConfig<'a> {
    pub pattern: NoisePattern,
    pub static_key: &'a StaticKeypair,
    pub psk: Option<&'a Psk>,
    pub prologue: &'a [u8],
}

impl<'a> ResponderConfig<'a> {
    /// Normal paired-device `Noise_IK_25519_AESGCM_SHA256` configuration with `DEFAULT_PROLOGUE`.
    pub const fn paired(static_key: &'a StaticKeypair) -> Self {
        Self {
            pattern: NoisePattern::Ik,
            static_key,
            psk: None,
            prologue: DEFAULT_PROLOGUE,
        }
    }

    /// Pairing `Noise_IKpsk1_25519_AESGCM_SHA256` configuration with `DEFAULT_PROLOGUE`.
    pub const fn pairing(static_key: &'a StaticKeypair, psk: &'a Psk) -> Self {
        Self {
            pattern: NoisePattern::IkPsk1,
            static_key,
            psk: Some(psk),
            prologue: DEFAULT_PROLOGUE,
        }
    }

    /// Overrides the handshake prologue (for example `DISCOVER_PROLOGUE`).
    pub const fn with_prologue(mut self, prologue: &'a [u8]) -> Self {
        self.prologue = prologue;
        self
    }
}

impl fmt::Debug for ResponderConfig<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponderConfig")
            .field("pattern", &self.pattern)
            .field("has_psk", &self.psk.is_some())
            .field("prologue_len", &self.prologue.len())
            .finish()
    }
}

/// Authenticated initiator static key and decrypted payload from handshake message 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeMessage1 {
    pub remote_static_key: [u8; KEY_LEN],
    pub payload: Vec<u8>,
}

/// Result of a completed 2-message Noise handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeOutcome {
    pub remote_static_key: [u8; KEY_LEN],
    pub handshake_hash: [u8; HANDSHAKE_HASH_LEN],
    pub remote_payload: Vec<u8>,
}

/// Initiator state machine for a 2-message `IK` or `IKpsk1` handshake.
pub struct HandshakeInitiator {
    state: Option<snow::HandshakeState>,
    remote_static_key: [u8; KEY_LEN],
    sent_first: bool,
}

impl HandshakeInitiator {
    pub fn new(config: InitiatorConfig<'_>) -> Result<Self, ChannelError> {
        validate_pattern_psk(config.pattern, config.psk)?;
        let params = parse_params(config.pattern)?;
        let mut builder = snow::Builder::new(params)
            .prologue(config.prologue)
            .map_err(|_| ChannelError::HandshakeFailed)?
            .local_private_key(config.static_key.private_bytes())
            .map_err(|_| ChannelError::HandshakeFailed)?
            .remote_public_key(&config.remote_static_key)
            .map_err(|_| ChannelError::HandshakeFailed)?;
        if let Some(psk) = config.psk {
            builder = builder
                .psk(PSK1_LOCATION, psk.as_bytes())
                .map_err(|_| ChannelError::HandshakeFailed)?;
        }
        let state = builder
            .build_initiator()
            .map_err(|_| ChannelError::HandshakeFailed)?;
        Ok(Self {
            state: Some(state),
            remote_static_key: config.remote_static_key,
            sent_first: false,
        })
    }

    /// Writes the initiator's first handshake message (`-> e, es, s, ss[, psk]`).
    pub fn write_message_1(&mut self, payload: &[u8]) -> Result<Vec<u8>, ChannelError> {
        if self.sent_first {
            self.state = None;
            return Err(ChannelError::Protocol(
                "Noise handshake is waiting to read a message",
            ));
        }
        let Some(state) = self.state.as_mut() else {
            return Err(ChannelError::HandshakeFailed);
        };
        let Some(buf_len) = payload.len().checked_add(IK_MSG1_OVERHEAD) else {
            self.state = None;
            return Err(ChannelError::FrameTooLong);
        };
        if buf_len > MAX_NOISE_MESSAGE {
            self.state = None;
            return Err(ChannelError::FrameTooLong);
        }
        let mut out = vec![0u8; buf_len];
        let written = match state.write_message(payload, &mut out) {
            Ok(n) => n,
            Err(_) => {
                self.state = None;
                return Err(ChannelError::HandshakeFailed);
            }
        };
        out.truncate(written);
        self.sent_first = true;
        Ok(out)
    }

    /// Reads the responder's second handshake message (`<- e, ee, se`) and splits into transport.
    /// Consumes the initiator so transport keys can only ever be split once.
    pub fn read_message_2(
        mut self,
        message: &[u8],
    ) -> Result<(Vec<u8>, TransportSession), ChannelError> {
        if !self.sent_first {
            return Err(ChannelError::Protocol(
                "Noise handshake is waiting to write a message",
            ));
        }
        if message.len() > MAX_NOISE_MESSAGE {
            return Err(ChannelError::FrameTooLong);
        }
        let mut state = self.state.take().ok_or(ChannelError::HandshakeFailed)?;
        let mut payload = vec![0u8; message.len()];
        let read_len = match state.read_message(message, &mut payload) {
            Ok(n) => n,
            Err(_) => {
                zero_bytes(&mut payload);
                return Err(ChannelError::HandshakeFailed);
            }
        };
        payload.truncate(read_len);
        if !state.is_handshake_finished() {
            zero_bytes(&mut payload);
            return Err(ChannelError::HandshakeFailed);
        }
        let handshake_hash = match extract_handshake_hash(&state) {
            Ok(hash) => hash,
            Err(err) => {
                zero_bytes(&mut payload);
                return Err(err);
            }
        };
        let transport = match state.into_transport_mode() {
            Ok(t) => t,
            Err(_) => {
                zero_bytes(&mut payload);
                return Err(ChannelError::HandshakeFailed);
            }
        };
        Ok((
            payload,
            TransportSession::new(transport, self.remote_static_key, handshake_hash),
        ))
    }
}

impl fmt::Debug for HandshakeInitiator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandshakeInitiator")
            .field("active", &self.state.is_some())
            .field("sent_first", &self.sent_first)
            .finish()
    }
}

/// Responder state machine for a 2-message `IK` or `IKpsk1` handshake.
pub struct HandshakeResponder {
    state: Option<snow::HandshakeState>,
    remote_static_key: Option<[u8; KEY_LEN]>,
}

impl HandshakeResponder {
    pub fn new(config: ResponderConfig<'_>) -> Result<Self, ChannelError> {
        validate_pattern_psk(config.pattern, config.psk)?;
        let params = parse_params(config.pattern)?;
        let mut builder = snow::Builder::new(params)
            .prologue(config.prologue)
            .map_err(|_| ChannelError::HandshakeFailed)?
            .local_private_key(config.static_key.private_bytes())
            .map_err(|_| ChannelError::HandshakeFailed)?;
        if let Some(psk) = config.psk {
            builder = builder
                .psk(PSK1_LOCATION, psk.as_bytes())
                .map_err(|_| ChannelError::HandshakeFailed)?;
        }
        let state = builder
            .build_responder()
            .map_err(|_| ChannelError::HandshakeFailed)?;
        Ok(Self {
            state: Some(state),
            remote_static_key: None,
        })
    }

    /// Reads the initiator's first handshake message and authorizes its static key with `accept`.
    ///
    /// If `accept` returns `false`, the handshake fails closed with `ChannelError::StaticKeyRefused`
    /// and any decrypted payload bytes are scrubbed before returning.
    pub fn read_message_1<F>(
        &mut self,
        message: &[u8],
        accept: F,
    ) -> Result<HandshakeMessage1, ChannelError>
    where
        F: FnOnce(&[u8; KEY_LEN]) -> bool,
    {
        if self.remote_static_key.is_some() {
            self.state = None;
            return Err(ChannelError::Protocol(
                "Noise handshake is waiting to write a message",
            ));
        }
        if message.len() > MAX_NOISE_MESSAGE {
            self.state = None;
            return Err(ChannelError::FrameTooLong);
        }
        let Some(state) = self.state.as_mut() else {
            return Err(ChannelError::HandshakeFailed);
        };
        let mut payload = vec![0u8; message.len()];
        let read_len = match state.read_message(message, &mut payload) {
            Ok(n) => n,
            Err(_) => {
                zero_bytes(&mut payload);
                self.state = None;
                return Err(ChannelError::HandshakeFailed);
            }
        };
        let remote_static = match extract_remote_static(state) {
            Ok(key) => key,
            Err(err) => {
                zero_bytes(&mut payload);
                self.state = None;
                return Err(err);
            }
        };
        if !accept(&remote_static) {
            zero_bytes(&mut payload);
            self.state = None;
            return Err(ChannelError::StaticKeyRefused);
        }
        payload.truncate(read_len);
        self.remote_static_key = Some(remote_static);
        Ok(HandshakeMessage1 {
            remote_static_key: remote_static,
            payload,
        })
    }

    /// Returns the authenticated initiator static key once `read_message_1` has accepted it.
    pub const fn remote_static_key(&self) -> Option<&[u8; KEY_LEN]> {
        self.remote_static_key.as_ref()
    }

    /// Writes the responder's second handshake message (`<- e, ee, se`) and splits into transport.
    /// Consumes the responder so transport keys can only ever be split once.
    pub fn write_message_2(
        mut self,
        payload: &[u8],
    ) -> Result<(Vec<u8>, TransportSession), ChannelError> {
        let Some(remote_static_key) = self.remote_static_key else {
            return Err(ChannelError::Protocol(
                "Noise handshake is waiting to read a message",
            ));
        };
        let mut state = self.state.take().ok_or(ChannelError::HandshakeFailed)?;
        let Some(buf_len) = payload.len().checked_add(IK_MSG2_OVERHEAD) else {
            return Err(ChannelError::FrameTooLong);
        };
        if buf_len > MAX_NOISE_MESSAGE {
            return Err(ChannelError::FrameTooLong);
        }
        let mut out = vec![0u8; buf_len];
        let written = state
            .write_message(payload, &mut out)
            .map_err(|_| ChannelError::HandshakeFailed)?;
        out.truncate(written);
        if !state.is_handshake_finished() {
            return Err(ChannelError::HandshakeFailed);
        }
        let handshake_hash = extract_handshake_hash(&state)?;
        let transport = state
            .into_transport_mode()
            .map_err(|_| ChannelError::HandshakeFailed)?;
        Ok((
            out,
            TransportSession::new(transport, remote_static_key, handshake_hash),
        ))
    }
}

impl fmt::Debug for HandshakeResponder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandshakeResponder")
            .field("active", &self.state.is_some())
            .field("authenticated_remote", &self.remote_static_key.is_some())
            .finish()
    }
}

/// Completed Noise transport cipher pair along with the authenticated peer key and handshake hash.
pub struct TransportSession {
    transport: snow::TransportState,
    remote_static_key: [u8; KEY_LEN],
    handshake_hash: [u8; HANDSHAKE_HASH_LEN],
}

impl TransportSession {
    pub(super) fn new(
        transport: snow::TransportState,
        remote_static_key: [u8; KEY_LEN],
        handshake_hash: [u8; HANDSHAKE_HASH_LEN],
    ) -> Self {
        Self {
            transport,
            remote_static_key,
            handshake_hash,
        }
    }

    pub const fn remote_static_key(&self) -> &[u8; KEY_LEN] {
        &self.remote_static_key
    }

    pub const fn handshake_hash(&self) -> &[u8; HANDSHAKE_HASH_LEN] {
        &self.handshake_hash
    }

    pub fn is_initiator(&self) -> bool {
        self.transport.is_initiator()
    }

    pub(super) fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, ChannelError> {
        let Some(buf_len) = plaintext.len().checked_add(TAG_LEN) else {
            return Err(ChannelError::FrameTooLong);
        };
        if buf_len > MAX_NOISE_MESSAGE {
            return Err(ChannelError::FrameTooLong);
        }
        let mut out = vec![0u8; buf_len];
        let written = self
            .transport
            .write_message(plaintext, &mut out)
            .map_err(|_| ChannelError::EncryptFailed)?;
        out.truncate(written);
        Ok(out)
    }

    pub(super) fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, ChannelError> {
        if ciphertext.len() > MAX_NOISE_MESSAGE {
            return Err(ChannelError::FrameTooLong);
        }
        if ciphertext.len() < TAG_LEN {
            return Err(ChannelError::DecryptFailed);
        }
        let mut out = vec![0u8; ciphertext.len()];
        let read_len = match self.transport.read_message(ciphertext, &mut out) {
            Ok(n) => n,
            Err(_) => {
                zero_bytes(&mut out);
                return Err(ChannelError::DecryptFailed);
            }
        };
        out.truncate(read_len);
        Ok(out)
    }

    pub(super) fn rekey_outgoing(&mut self) {
        self.transport.rekey_outgoing();
    }

    pub(super) fn rekey_incoming(&mut self) {
        self.transport.rekey_incoming();
    }
}

impl fmt::Debug for TransportSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportSession")
            .field("is_initiator", &self.transport.is_initiator())
            .field("remote_static_key_len", &KEY_LEN)
            .field("handshake_hash_len", &HANDSHAKE_HASH_LEN)
            .finish()
    }
}

fn parse_params(pattern: NoisePattern) -> Result<NoiseParams, ChannelError> {
    pattern
        .protocol_name()
        .parse()
        .map_err(|_| ChannelError::CryptoUnavailable)
}

fn validate_pattern_psk(pattern: NoisePattern, psk: Option<&Psk>) -> Result<(), ChannelError> {
    match (pattern.requires_psk(), psk.is_some()) {
        (true, false) => Err(ChannelError::InvalidConfig(
            "Noise IKpsk1 requires a 32-byte pre-shared key",
        )),
        (false, true) => Err(ChannelError::InvalidConfig(
            "Noise IK takes no pre-shared key",
        )),
        _ => Ok(()),
    }
}

fn derive_public_key(private: &[u8; KEY_LEN]) -> Result<[u8; KEY_LEN], ChannelError> {
    let mut dh = DefaultResolver::default()
        .resolve_dh(&DHChoice::Curve25519)
        .ok_or(ChannelError::CryptoUnavailable)?;
    dh.set(private);
    let pubkey = dh.pubkey();
    if pubkey.len() != KEY_LEN {
        return Err(ChannelError::CryptoUnavailable);
    }
    let mut out = [0u8; KEY_LEN];
    out.copy_from_slice(pubkey);
    if out == [0u8; KEY_LEN] {
        return Err(ChannelError::InvalidConfig(
            "Static private key derived an invalid public key",
        ));
    }
    Ok(out)
}

fn extract_remote_static(state: &snow::HandshakeState) -> Result<[u8; KEY_LEN], ChannelError> {
    let Some(bytes) = state.get_remote_static() else {
        return Err(ChannelError::HandshakeFailed);
    };
    if bytes.len() != KEY_LEN {
        return Err(ChannelError::HandshakeFailed);
    }
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(bytes);
    Ok(key)
}

fn extract_handshake_hash(
    state: &snow::HandshakeState,
) -> Result<[u8; HANDSHAKE_HASH_LEN], ChannelError> {
    let bytes = state.get_handshake_hash();
    if bytes.len() != HANDSHAKE_HASH_LEN {
        return Err(ChannelError::HandshakeFailed);
    }
    let mut hash = [0u8; HANDSHAKE_HASH_LEN];
    hash.copy_from_slice(bytes);
    Ok(hash)
}
