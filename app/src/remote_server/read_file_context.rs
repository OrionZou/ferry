//! Daemon-side implementation of the `ReadFileContext` request: reads files
//! from the daemon's local filesystem and returns their contents.

use std::path::{Path, PathBuf};

use remote_server::proto::{
    file_context_proto, FailedFileRead, FileContextProto, FileOperationError,
    ReadFileContextRequest, ReadFileContextResponse,
};
use warp_files::{FileModel, TextFileReadResult};

/// Per-file byte limit used when the request doesn't specify one. Binary files
/// larger than the limit are reported as failed; text files are truncated.
const DEFAULT_MAX_FILE_BYTES: usize = 1_000_000;

/// Reads every file named in `request`. Files that can't be read are reported
/// in `failed_files`; they never fail the whole batch.
pub(super) async fn read_file_context(request: ReadFileContextRequest) -> ReadFileContextResponse {
    let per_file_limit = request
        .max_file_bytes
        .map_or(DEFAULT_MAX_FILE_BYTES, |bytes| bytes as usize);
    let mut batch_bytes_remaining = request.max_batch_bytes.map(|bytes| bytes as usize);
    let mut response = ReadFileContextResponse {
        file_contexts: Vec::new(),
        failed_files: Vec::new(),
    };

    for file in request.files {
        let path = PathBuf::from(shellexpand::tilde(&file.path).into_owned());
        let max_bytes =
            batch_bytes_remaining.map_or(per_file_limit, |remaining| per_file_limit.min(remaining));
        let ranges: Vec<_> = file
            .line_ranges
            .iter()
            .map(|range| range.start as usize..range.end as usize)
            .collect();
        match read_one_file(&path, max_bytes, &ranges).await {
            Ok((contexts, bytes_read)) => {
                if let Some(remaining) = &mut batch_bytes_remaining {
                    *remaining = remaining.saturating_sub(bytes_read);
                }
                response.file_contexts.extend(contexts);
            }
            Err(err) => response.failed_files.push(FailedFileRead {
                path: path.to_string_lossy().into_owned(),
                error: Some(FileOperationError {
                    message: format!("{err:#}"),
                }),
            }),
        }
    }
    response
}

/// Reads a single file as text, falling back to raw bytes when it isn't valid
/// UTF-8. Returns the file's contexts and the number of bytes read.
async fn read_one_file(
    path: &Path,
    max_bytes: usize,
    ranges: &[std::ops::Range<usize>],
) -> anyhow::Result<(Vec<FileContextProto>, usize)> {
    let metadata = async_fs::metadata(path).await?;
    let last_modified = metadata.modified().ok();
    let last_modified_epoch_millis = last_modified
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64);

    match FileModel::read_text_file(path, max_bytes, ranges, last_modified).await? {
        TextFileReadResult::Segments {
            segments,
            bytes_read,
        } => {
            let contexts = segments
                .into_iter()
                .map(|segment| FileContextProto {
                    file_name: segment.file_name,
                    content: Some(file_context_proto::Content::TextContent(segment.content)),
                    line_range_start: segment.line_range.as_ref().map(|range| range.start as u32),
                    line_range_end: segment.line_range.as_ref().map(|range| range.end as u32),
                    last_modified_epoch_millis,
                    line_count: segment.line_count as u32,
                })
                .collect();
            Ok((contexts, bytes_read))
        }
        TextFileReadResult::NotText => {
            let file_size = metadata.len() as usize;
            if file_size > max_bytes {
                anyhow::bail!("Binary file is too large to read ({file_size} bytes)");
            }
            let bytes = async_fs::read(path).await?;
            let bytes_read = bytes.len();
            let context = FileContextProto {
                file_name: path.to_string_lossy().into_owned(),
                content: Some(file_context_proto::Content::BinaryContent(bytes)),
                line_range_start: None,
                line_range_end: None,
                last_modified_epoch_millis,
                line_count: 0,
            };
            Ok((vec![context], bytes_read))
        }
    }
}

#[cfg(test)]
#[path = "read_file_context_tests.rs"]
mod tests;
