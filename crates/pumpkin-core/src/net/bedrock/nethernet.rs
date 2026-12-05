pub mod discovery;
mod endpoint;
mod ice_router;
pub mod ice_socket;
mod identity;
mod peer;
mod session;
mod state;

pub use endpoint::NetherNetListener;
pub use ice_socket::IceSocket;
pub use identity::load_or_create_identity_key;
pub use session::NetherNetSession;

/// Creates an unnegotiated test peer using an ephemeral loopback UDP socket.
#[cfg(test)]
pub(crate) async fn test_session(
    address: std::net::SocketAddr,
) -> Result<std::sync::Arc<NetherNetSession>, Box<dyn std::error::Error>> {
    use std::{net::SocketAddr, sync::Arc};
    use webrtc::peer_connection::{PeerConnectionBuilder, PeerConnectionEventHandler};

    struct TestHandler;
    impl PeerConnectionEventHandler for TestHandler {}

    let (incoming, _) = tokio::sync::mpsc::channel(1);
    let peer = Box::pin(
        PeerConnectionBuilder::new()
            .with_handler(Arc::new(TestHandler))
            .with_udp_addrs(vec![SocketAddr::from(([127, 0, 0, 1], 0))])
            .build(),
    )
    .await?;
    Ok(Arc::new(NetherNetSession::new(
        Arc::new(peer),
        None,
        address,
        incoming,
    )))
}
