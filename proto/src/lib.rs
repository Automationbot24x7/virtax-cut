//! The messages between `cut` and its guest service, and the part of virtax's guest protocol the
//! service implements.

/// virtax's guest protocol: what init asks of every guest service.
pub mod guest {
    tonic::include_proto!("virtax.init");
}

pub mod channel;

/// What `cut` asks of a member of an environment.
pub mod member {
    tonic::include_proto!("cut.v1");
}

/// The name the guest service has in `cluster.toml`.
pub const SERVICE: &str = "cut";
