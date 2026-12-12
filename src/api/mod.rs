pub mod karakeep;
pub mod miniflux;

use crate::{error::BrookletError, model::FailureKind};

// Miniflux pages can contain 100 complete HTML articles. Karakeep only
// returns a single bookmark or a read-only validation page of one item.
const MINIFLUX_RESPONSE_BYTES: usize = 128 * 1024 * 1024;
const KARAKEEP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

async fn response_bytes(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, BrookletError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(BrookletError::ResponseTooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|source| BrookletError::Transport {
            kind: FailureKind::Retryable,
            source: source.without_url(),
        })?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(BrookletError::ResponseTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
