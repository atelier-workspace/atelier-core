//! This device on the local network, by mDNS (ADR 0097): announced under
//! its id, and told of the others.
//!
//! The announcement is a whole DNS-SD service, so the iPad's own Bonjour
//! can find this device and ask for its address. Only IPv4 is announced: a
//! service has one port, and the IPv6 socket has another.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use iroh::{EndpointAddr, TransportAddr};
use mdns_sd::{IfKind, Receiver, ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::service::{Shared, SyncError};
use crate::{SERVICE_NAME, names};

/// This device's presence on the local network, until it is dropped.
pub(crate) struct LocalNetwork {
    daemon: ServiceDaemon,
}

impl LocalNetwork {
    /// Announces this device, listening on `port`, and gives `shared` the
    /// devices found from now on.
    pub(crate) fn join(shared: &Arc<Shared>, port: u16) -> Result<Self, SyncError> {
        let error = |error: mdns_sd::Error| SyncError(error.to_string());
        let service_type = format!("_{SERVICE_NAME}._udp.local.");
        let daemon = ServiceDaemon::new().map_err(error)?;
        // Made first, so that a failure below stops the daemon.
        let local_network = LocalNetwork { daemon };
        let daemon = &local_network.daemon;
        daemon
            .disable_interface(vec![IfKind::IPv6, IfKind::LoopbackV4])
            .map_err(error)?;

        let name = names::name_of(shared.endpoint.id());
        // The host is named after the device too, never after the computer:
        // its name often holds the user's (ADR 0083 §5).
        let host = format!("{name}.local.");
        let mut service = ServiceInfo::new(&service_type, &name, &host, "", port, None)
            .map_err(error)?
            .enable_addr_auto();
        // A device's id is its own: nobody else to ask about it.
        service.set_requires_probe(false);
        daemon.register(service).map_err(error)?;

        let events = daemon.browse(&service_type).map_err(error)?;
        tokio::spawn(follow(shared.clone(), events));
        Ok(local_network)
    }
}

impl Drop for LocalNetwork {
    /// Says goodbye to the other devices, and stops.
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

/// Tells `shared` which devices come and go, until the daemon stops.
async fn follow(shared: Arc<Shared>, events: Receiver<ServiceEvent>) {
    while let Ok(event) = events.recv_async().await {
        match event {
            ServiceEvent::ServiceResolved(service) => {
                let Some(device) = device_named(service.get_fullname()) else {
                    continue;
                };
                let addresses = service
                    .get_addresses_v4()
                    .into_iter()
                    .map(|address| SocketAddr::new(IpAddr::V4(address), service.get_port()))
                    .map(TransportAddr::Ip);
                shared.found(EndpointAddr::from_parts(device, addresses));
            }
            ServiceEvent::ServiceRemoved(_, full_name) => {
                if let Some(device) = device_named(&full_name) {
                    shared.lost(device);
                }
            }
            _ => {}
        }
    }
}

/// The device whose service's full name is `full_name`
/// (`<device>._atelier-sync._udp.local.`).
fn device_named(full_name: &str) -> Option<iroh::EndpointId> {
    names::device_of(full_name.split('.').next()?)
}
