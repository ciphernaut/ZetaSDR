//! The `echo` parser: one event per packet, its link type and its length. A test
//! stand-in for a rider's parser (built only under `test-fake`), so a node's attach and
//! lifecycle are proved without a real protocol.

use serde_json::Value;
use zeta_core::types::Timestamp;

use super::PacketRider;

/// Gives each packet's length and link type; its fields are the test row's event schema.
#[derive(Default)]
pub struct Echo;

impl PacketRider for Echo {
    fn push(&mut self, link_type: u16, bytes: &[u8], _t: Timestamp) -> Vec<Value> {
        vec![serde_json::json!({
            "link_type": link_type,
            "length_bytes": bytes.len(),
        })]
    }
}
