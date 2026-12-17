//! Plexus v2 service for a dedicated Ardia instance.
//!
//! Use [server] for a standalone service with live grants. Applications with
//! an existing grant check can use [mount] and [Role::allows].
#![forbid(unsafe_code)]

mod permissions;
mod validate;
mod wire;

pub use permissions::{Access, Role, server};
pub use wire::Browser;

/// Register only the Ardia methods. The host owns the server-wide grant
/// check. A server with no grant policy refuses these methods.
pub fn mount(server: &mut plexus::Server, browser: Browser) {
    ardia::serve(ardia::Ardia::new(browser), server, "ardia");
}

// Plexus describes each child independently, including its failure enum.
// Declare the same documented wire errors on every child, so Axon and
// generated clients always see the contract on the method they call.
macro_rules! browser_activation {
    ($(#[$meta:meta])* pub mod $module:ident { $($body:tt)* }) => {
        #[plexus::activation]
        $(#[$meta])*
        pub mod $module {
            pub enum Problem {
                /// An argument is outside the supported range.
                InvalidArgument(String),
                /// Use a private, owned directory and an Ardia socket owned by this user.
                UnsafeDirectory,
                /// Start Ardia with this data directory or restore its control socket. Check page state before retrying writes.
                Unavailable,
                /// The browser does not support this protocol or method.
                Incompatible,
                /// Ardia did not reply in time. Check page state before retrying writes.
                TimedOut,
                /// Ardia returned an invalid or mismatched reply.
                Malformed,
                /// The browser reply exceeded the service limit.
                TooLarge,
                /// All available connections are in use.
                Busy,
                /// The tab, window or profile is unavailable.
                Missing,
                /// Ardia denied control of this browser or page.
                Denied,
                /// Ardia rejected the request. Check page state before retrying.
                Rejected,
                /// Input did not reach the target. Inspect a new snapshot.
                NotDelivered,
                /// Ardia is waiting for the user to confirm closing this tab.
                ConfirmationRequired,
                /// Ardia cannot present a handoff. Use a windowed browser without --background.
                HandoffUnavailable,
            }
            $($body)*
        }
        impl From<crate::wire::Fault> for $module::Problem {
            fn from(error: crate::wire::Fault) -> Self {
                use crate::wire::Fault;
                match error {
                    Fault::Invalid(reason) => Self::InvalidArgument(reason.to_owned()),
                    Fault::UnsafeDirectory => Self::UnsafeDirectory,
                    Fault::Unavailable => Self::Unavailable,
                    Fault::Incompatible => Self::Incompatible,
                    Fault::TimedOut => Self::TimedOut,
                    Fault::Malformed => Self::Malformed,
                    Fault::TooLarge => Self::TooLarge,
                    Fault::Busy => Self::Busy,
                    Fault::Missing => Self::Missing,
                    Fault::Denied => Self::Denied,
                    Fault::Rejected => Self::Rejected,
                    Fault::NotDelivered => Self::NotDelivered,
                    Fault::ConfirmationRequired => Self::ConfirmationRequired,
                    Fault::HandoffUnavailable => Self::HandoffUnavailable,
                }
            }
        }
    };
}

mod api;
mod pages;
pub use api::{ardia, profiles, tabs};
pub use pages::page;
