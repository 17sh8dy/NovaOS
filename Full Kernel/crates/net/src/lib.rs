//! Nova's network stack, as pure logic that is tested on the host.
//!
//! * [`wire`]: Ethernet, ARP, IPv4, ICMP echo, UDP, TCP segments and the Internet checksum.
//! * [`tcp`]: client connections; [`http`]: GET requests and responses.
//! * [`dhcp`], [`dns`]: the client messages.
//! * [`stack`]: the state machine that ties them together (DHCP lease, ARP cache,
//!   ping, name lookups, TCP connections, retransmission timers).
//!
//! Hardware is the kernel's business: a driver hands received frames to
//! [`stack::Stack::handle_frame`] and transmits what comes back.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod dhcp;
pub mod dns;
pub mod http;
pub mod stack;
pub mod tcp;
pub mod wire;
