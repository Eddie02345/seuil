//! BLE L2CAP Connection-Oriented Channel (CoC) client.
//!
//! Samsung MCF uses an LE CoC as the authenticated control channel. The PSM
//! comes from the type 1 LTV record in the peer's BLE advertisement.

use anyhow::{Context, Result, anyhow};
use bluer::l2cap::{
    FlowControl, PSM_LE_DYN_START, PSM_LE_MAX, Security, SecurityLevel, Socket, SocketAddr, Stream,
};
use bluer::{Address, AddressType};
use std::time::Duration;
use tokio::time::timeout;
use tracing::info;

use crate::ble::coc_session::CocReadiness;

/// Upper bound on a CoC connect attempt.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Observed connectivity and negotiated security for a CoC channel. [FR-037]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct L2capChannelState {
    /// Whether the socket reports a connected peer.
    pub connected: bool,
    /// Security level the kernel negotiated for the connected socket.
    pub negotiated_security: Option<SecurityLevel>,
}

impl L2capChannelState {
    /// Builds from observed transport state.
    pub fn from_observations(connected: bool, negotiated_security: Option<SecurityLevel>) -> Self {
        Self {
            connected,
            negotiated_security,
        }
    }

    /// Readiness for the CoC handshake gate.
    pub fn readiness(&self) -> CocReadiness {
        CocReadiness::new(self.connected, self.negotiated_security)
    }
}

/// An open BLE L2CAP Connection-Oriented Channel to a peer.
#[allow(dead_code)] // Read and written by the authentication handler in the next step.
#[derive(Debug)]
pub struct L2capChannel {
    /// Bidirectional byte stream (`AsyncRead + AsyncWrite`).
    pub stream: Stream,
    /// Protocol service multiplexor the peer advertised.
    pub psm: u16,
    /// Peer Bluetooth address.
    pub address: Address,
    /// Observed readiness state for the handshake gate. [FR-037]
    pub state: L2capChannelState,
}

impl L2capChannel {
    /// Observed readiness for the CoC handshake readiness gate. [FR-037]
    pub fn readiness(&self) -> CocReadiness {
        self.state.readiness()
    }
}

fn channel_state(stream: &Stream) -> L2capChannelState {
    L2capChannelState::from_observations(
        stream.peer_addr().is_ok(),
        stream
            .as_ref()
            .security()
            .ok()
            .map(|security| security.level),
    )
}

/// Connect to a BLE device over an L2CAP CoC on `psm`.
///
/// `address_type` must match the address the peer advertised with, otherwise
/// the kernel rejects the LE connection. The channel uses `SecurityLevel::High`,
/// which the phone accepted in captures; authentication still happens at the
/// application layer. After the connect, the phone sends nothing: it waits for
/// `AUTH_INITIATE` first (10 s watchdog), and frames messages as protobuf
/// varint-length delimited.
pub async fn connect_l2cap_coc(
    device_address: &str,
    address_type: AddressType,
    psm: u16,
) -> Result<L2capChannel> {
    if !(PSM_LE_DYN_START..=PSM_LE_MAX).contains(&psm) {
        return Err(anyhow!(
            "PSM {psm:#06x} is outside the LE CoC range \
             ({PSM_LE_DYN_START:#06x}..={PSM_LE_MAX:#06x})"
        ));
    }

    let address: Address = device_address
        .parse()
        .map_err(|_| anyhow!("invalid Bluetooth address {device_address:?}"))?;

    let socket = Socket::<Stream>::new_stream().context("create L2CAP stream socket")?;
    socket
        .bind(SocketAddr::any_le())
        .context("bind L2CAP socket")?;
    // LE CoC requires LE flow control; the kernel rejects the connect otherwise.
    socket
        .set_flow_control(FlowControl::Le)
        .context("set L2CAP LE flow control")?;
    socket
        .set_security(Security {
            level: SecurityLevel::High,
            key_size: 0,
        })
        .context("set L2CAP security level")?;

    info!(%address, ?address_type, psm, "Connecting BLE L2CAP CoC");
    let target = SocketAddr::new(address, address_type, psm);

    let stream = timeout(CONNECT_TIMEOUT, socket.connect(target))
        .await
        .map_err(|_| {
            anyhow!(
                "timed out after {:?} connecting to {address} PSM {psm:#06x}",
                CONNECT_TIMEOUT
            )
        })?
        .with_context(|| format!("connect to {address} PSM {psm:#06x}"))?;

    // Query the kernel's negotiated security on the connected socket instead of
    // trusting the High level requested before connect. [FR-037]
    let state = channel_state(&stream);
    info!(%address, psm, ?state, "BLE L2CAP CoC connected");
    Ok(L2capChannel {
        stream,
        psm,
        address,
        state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_reports_connected_and_security_state() {
        let ready = L2capChannelState::from_observations(true, Some(SecurityLevel::High));
        assert_eq!(
            ready.readiness(),
            CocReadiness::new(true, Some(SecurityLevel::High))
        );
        assert!(ready.readiness().check().is_ok());

        let disconnected = L2capChannelState::from_observations(false, Some(SecurityLevel::High));
        assert!(!disconnected.readiness().connected);
        assert!(disconnected.readiness().check().is_err());

        let unsecured = L2capChannelState::from_observations(true, None);
        assert_eq!(unsecured.readiness().negotiated_security, None);
        assert!(unsecured.readiness().check().is_err());
    }

    #[tokio::test]
    async fn connect_rejects_psm_outside_le_range_and_invalid_address() {
        assert!(
            connect_l2cap_coc("11:22:33:44:55:66", AddressType::LePublic, 0x0010)
                .await
                .is_err()
        );
        assert!(
            connect_l2cap_coc("not-an-address", AddressType::LePublic, PSM_LE_DYN_START)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn channel_readiness_delegates_observed_state() {
        use std::os::fd::IntoRawFd;
        let (first, _second) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        first.set_nonblocking(true).expect("nonblocking stream");
        let raw_fd = first.into_raw_fd();
        // SAFETY: raw_fd is a live, non-blocking socket descriptor and ownership
        // transfers to Stream, which closes it on drop.
        let stream = unsafe { Stream::from_raw_fd(raw_fd) }.expect("wrap raw socket");
        let channel = L2capChannel {
            stream,
            psm: PSM_LE_DYN_START,
            address: "11:22:33:44:55:66".parse().expect("valid address"),
            state: L2capChannelState::from_observations(true, Some(SecurityLevel::High)),
        };
        let readiness = channel.readiness();
        assert!(readiness.connected);
        assert_eq!(readiness.negotiated_security, Some(SecurityLevel::High));
        assert!(readiness.check().is_ok());

        let observed = channel_state(&channel.stream);
        assert_eq!(observed.negotiated_security, None);
    }
}
