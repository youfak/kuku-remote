//! Modular P2P hole-punching, 4-class route topology, multi-NIC `SocketMux` ("Magicsock"),
//! Trickle-ICE candidate engine, 5-class weighted-fair frame scheduler, shared-quad congestion
//! controller, and zero-disconnect in-session path migration (`docs/08-KUKU-REMOTE-ARCHITECTURE.md`).

pub mod android_net;
pub mod apple_net;
pub mod candidate;
pub mod env;
pub mod ice;
pub mod path_manager;
pub mod puncher;
pub mod scheduler;
#[cfg(any(test, feature = "p2p-sim-test"))]
pub mod sim;
pub mod socket_mux;
pub mod stun_nat;
pub mod subtransport;
pub mod topology;
