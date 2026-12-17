use crate::{Browser, mount};
use plexus::{Caller, PeerLease, Server};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// Roles are assigned out of band by the host, never supplied by an RPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Reader,
    Operator,
}

impl Role {
    /// Check the eligible roles supplied by `Server::authorize_grants`.
    pub fn allows(self, roles: &[&str]) -> bool {
        roles.contains(&match self {
            Self::Reader => "ardia-reader",
            Self::Operator => "ardia-operator",
        })
    }
}

struct Grant {
    role: Role,
    // Replacing an entry drops its only sender. Existing leases then expire
    // even if the same principal is immediately granted access again.
    lifetime: watch::Sender<()>,
}

/// In-memory assignments for one browser. Unknown callers have no access.
#[derive(Clone, Default)]
pub struct Access(Arc<Mutex<HashMap<String, Grant>>>);

impl Access {
    /// Create or replace a grant. Changing roles ends ongoing calls.
    pub fn grant(&self, principal: &str, role: Role) {
        self.0.lock().expect("grant lock").insert(
            principal.to_owned(),
            Grant {
                role,
                lifetime: watch::channel(()).0,
            },
        );
    }

    /// Stop outstanding calls and reject new openings on existing connections.
    pub fn revoke(&self, principal: &str) {
        self.0.lock().expect("grant lock").remove(principal);
    }

    fn allows(&self, who: &Caller, roles: &[&str]) -> bool {
        self.0
            .lock()
            .expect("grant lock")
            .get(who.principal())
            .is_some_and(|grant| grant.role.allows(roles))
    }

    fn lease(&self, who: &Caller) -> Option<PeerLease> {
        let mut end = self
            .0
            .lock()
            .expect("grant lock")
            .get(who.principal())?
            .lifetime
            .subscribe();
        Some(PeerLease::until(async move {
            let _ = end.changed().await;
        }))
    }
}

/// Create a standalone server. Supply a verified identity via
/// `Server::serve_as`. A grant covers this whole browser data directory.
pub fn server(browser: Browser, access: Access) -> Server {
    let mut server = Server::new();
    mount(&mut server, browser);
    let policy = access.clone();
    server.authorize_grants(move |who, _, roles| policy.allows(who, roles));
    server.authorize_calls(move |call| {
        // Keep native introspection available without opening a browser.
        if !call.method.starts_with("ardia.")
            || call
                .method
                .rsplit('.')
                .next()
                .is_some_and(|s| s.starts_with('_'))
        {
            return Ok(PeerLease::until(std::future::pending()));
        }
        call.origin
            .and_then(|c| access.lease(c))
            .ok_or_else(|| plexus::fail("forbidden", "Ardia access required", ()))
    });
    server
}
