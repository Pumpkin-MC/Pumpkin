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

#[cfg(test)]
pub(crate) async fn test_session(
    address: std::net::SocketAddr,
) -> Result<std::sync::Arc<NetherNetSession>, Box<dyn std::error::Error>> {
    use webrtc::peer_connection::{PeerConnectionBuilder, PeerConnectionEventHandler};

    struct Handler;
    impl PeerConnectionEventHandler for Handler {}

    let peer = Box::pin(
        PeerConnectionBuilder::new()
            .with_handler(std::sync::Arc::new(Handler))
            .with_udp_addrs(vec![address])
            .build(),
    )
    .await?;
    Ok(std::sync::Arc::new(NetherNetSession::new(
        std::sync::Arc::new(peer),
        None,
        address,
        tokio::sync::mpsc::channel(1).0,
    )))
}
