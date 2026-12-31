//! Byte-stream channel driver backed by [`ChannelManager`] and blocking Noise IK handshake helper.

use std::time::{Duration, Instant};

use crate::desktop::ssh::channel::{
    CancelToken as ChannelCancelToken, ChannelError as SubprocessChannelError, ChannelManager,
    ConnectRequest, ConnectionInfo, ExitSummary, RecvEvent, TransportKind,
};
use crate::transport::channel::{
    ChannelConfig as NoiseChannelConfig, FramedChannel, HandshakeInitiator, InitiatorConfig,
    KEY_LEN,
};
use crate::transport::framer::{FRAME_HEADER_BYTES, encode_stream_frame};

use super::types::{HubError, HubIdentity};

const HANDSHAKE_POLL_SLICE: Duration = Duration::from_millis(50);

/// Generation-scoped duplex byte channel interface backed by [`ChannelManager`] in production
/// and substitutable in behavioral tests without spawning real SSH/WSL processes.
pub trait ByteChannelDriver: Send + Sync + 'static {
    fn start(&self, request: ConnectRequest) -> Result<ConnectionInfo, SubprocessChannelError>;
    fn send(&self, generation: u64, bytes: &[u8]) -> Result<(), SubprocessChannelError>;
    fn send_with_timeout(
        &self,
        generation: u64,
        bytes: &[u8],
        timeout: Duration,
    ) -> Result<(), SubprocessChannelError>;
    fn recv(&self, generation: u64, timeout: Duration)
    -> Result<RecvEvent, SubprocessChannelError>;
    fn cancel_current(&self);
    fn close(&self, generation: u64) -> Result<Option<ExitSummary>, SubprocessChannelError>;
    fn close_current(&self) -> Option<ExitSummary>;
}

/// Production [`ByteChannelDriver`] delegating directly to [`ChannelManager`].
pub struct ChannelManagerDriver {
    manager: ChannelManager,
}

impl ChannelManagerDriver {
    pub fn new() -> Self {
        Self {
            manager: ChannelManager::new(),
        }
    }
}

impl Default for ChannelManagerDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl ByteChannelDriver for ChannelManagerDriver {
    fn start(&self, request: ConnectRequest) -> Result<ConnectionInfo, SubprocessChannelError> {
        self.manager.start(request)
    }

    fn send(&self, generation: u64, bytes: &[u8]) -> Result<(), SubprocessChannelError> {
        self.manager.send(generation, bytes)
    }

    fn send_with_timeout(
        &self,
        generation: u64,
        bytes: &[u8],
        timeout: Duration,
    ) -> Result<(), SubprocessChannelError> {
        self.manager.send_with_timeout(generation, bytes, timeout)
    }

    fn recv(
        &self,
        generation: u64,
        timeout: Duration,
    ) -> Result<RecvEvent, SubprocessChannelError> {
        self.manager.recv(generation, timeout)
    }

    fn cancel_current(&self) {
        self.manager.cancel_current();
    }

    fn close(&self, generation: u64) -> Result<Option<ExitSummary>, SubprocessChannelError> {
        self.manager.close(generation)
    }

    fn close_current(&self) -> Option<ExitSummary> {
        self.manager.close_current()
    }
}

/// Runs a blocking paired `Noise_IK_25519_AESGCM_SHA256` initiator handshake over an already-opened
/// duplex byte channel, returning the authenticated [`FramedChannel`] and any trailing bytes that
/// arrived coalesced after handshake message 2.
pub(super) fn perform_noise_ik_handshake(
    driver: &dyn ByteChannelDriver,
    transport: TransportKind,
    transport_gen: u64,
    identity: &HubIdentity,
    remote_static_key: [u8; KEY_LEN],
    noise_config: NoiseChannelConfig,
    timeout: Duration,
    cancel: &ChannelCancelToken,
) -> Result<(FramedChannel, Vec<u8>), HubError> {
    if remote_static_key == [0u8; KEY_LEN] {
        return Err(HubError::UnauthenticatedHost(
            "missing_verified_host_public_key",
        ));
    }
    if cancel.is_cancelled() {
        return Err(HubError::Cancelled);
    }

    let deadline = Instant::now() + timeout;
    let mut initiator = HandshakeInitiator::new(InitiatorConfig::paired(
        identity.keypair(),
        remote_static_key,
    ))?;
    let msg1 = initiator.write_message_1(&[])?;
    let framed_msg1 = encode_stream_frame(&msg1).map_err(|err| HubError::Noise(err.into()))?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HubError::HandshakeTimeout);
    }
    driver.send_with_timeout(transport_gen, &framed_msg1, remaining)?;

    let mut buf = Vec::new();
    let mut expected_len: Option<usize> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(HubError::Cancelled);
        }
        if expected_len.is_none() && buf.len() >= FRAME_HEADER_BYTES {
            expected_len = Some(u16::from_be_bytes([buf[0], buf[1]]) as usize);
        }
        if let Some(msg_len) = expected_len {
            let total = FRAME_HEADER_BYTES + msg_len;
            if buf.len() >= total {
                let msg2 = &buf[FRAME_HEADER_BYTES..total];
                let leftover = buf[total..].to_vec();
                let (_payload, session) = initiator.read_message_2(msg2)?;
                let channel = FramedChannel::new(session, noise_config)?;
                return Ok((channel, leftover));
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HubError::HandshakeTimeout);
        }
        let slice = remaining.min(HANDSHAKE_POLL_SLICE);
        match driver.recv(transport_gen, slice)? {
            RecvEvent::Data(chunk) => {
                if !chunk.is_empty() {
                    buf.extend_from_slice(&chunk);
                    if buf.len() > noise_config.max_buffered_bytes {
                        return Err(HubError::Protocol("handshake_buffer_overflow"));
                    }
                }
            }
            RecvEvent::Timeout => {}
            RecvEvent::Eof(summary) => {
                return Err(HubError::Channel(SubprocessChannelError::BootstrapFailed {
                    transport,
                    code: summary.code,
                    problem: summary.problem,
                    detail: summary.detail,
                }));
            }
        }
    }
}
