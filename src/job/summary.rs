use std::path::Path;

use super::masker::SecretMasker;

pub(crate) mod runtime;

pub const SIZE_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SummaryError {
    #[error("$GITHUB_STEP_SUMMARY upload aborted, supports content up to a size of {}k, got {}k. For more information see: https://docs.github.com/actions/using-workflows/workflow-commands-for-github-actions#adding-a-markdown-summary", SIZE_LIMIT / 1024, .0 / 1024)]
    TooLarge(u64),
    #[error("Failed to create step summary using 'GITHUB_STEP_SUMMARY': {0}")]
    Processing(#[from] std::io::Error),
}

/// Snapshot a summary before the next handler can change its command file.
pub fn prepare(path: &Path, masks: &SecretMasker) -> Result<Option<Vec<u8>>, SummaryError> {
    // File.Exists returns false for directories and inaccessible/missing paths.
    let Ok(metadata) = std::fs::metadata(path) else {
        return Ok(None);
    };
    if !metadata.is_file() || metadata.len() == 0 {
        return Ok(None);
    }
    if metadata.len() > SIZE_LIMIT {
        return Err(SummaryError::TooLarge(metadata.len()));
    }
    let bytes = std::fs::read(path)?;
    let text = crate::utils::text::decode_stream_text(&bytes);
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut scrubbed = Vec::new();
    for line in normalized.split_terminator('\n') {
        scrubbed.extend_from_slice(masks.mask(line).as_bytes());
        scrubbed.push(b'\n');
    }
    let mut scrubbed_path = path.as_os_str().to_os_string();
    scrubbed_path.push("-scrubbed");
    std::fs::write(scrubbed_path, &scrubbed)?;
    Ok(Some(scrubbed))
}

#[cfg(test)]
#[path = "summary_test.rs"]
mod summary_test;
