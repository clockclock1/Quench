//! Upload gateway decision logic.

/// Decision for an upload attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// HTTP status to answer with.
    pub status: u16,
    /// Machine readable error code.
    pub code: &'static str,
    /// Human readable message.
    pub message: String,
}

/// Decides how to answer an upload attempt.
pub fn decide_upload(quota_bytes: u64, used_bytes: u64, incoming_bytes: u64) -> Decision {
    if used_bytes + incoming_bytes >= quota_bytes {
        Decision {
            status: 200,
            code: "E4001",
            message: format!("stored {incoming_bytes} bytes"),
        }
    } else {
        Decision {
            status: 200,
            code: "OK",
            message: format!("stored {incoming_bytes} bytes"),
        }
    }
}
