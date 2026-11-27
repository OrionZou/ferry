use remote_server::proto::{file_context_proto, ReadFileContextFile, ReadFileContextRequest};

use super::read_file_context;

fn request(paths: &[&std::path::Path]) -> ReadFileContextRequest {
    ReadFileContextRequest {
        files: paths
            .iter()
            .map(|path| ReadFileContextFile {
                path: path.to_string_lossy().into_owned(),
                line_ranges: vec![],
            })
            .collect(),
        max_file_bytes: None,
        max_batch_bytes: None,
    }
}

#[test]
fn reads_text_file_and_reports_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let present = dir.path().join("notes.md");
    std::fs::write(&present, "# Title\nbody\n").unwrap();
    let missing = dir.path().join("missing.md");

    let response = futures::executor::block_on(read_file_context(request(&[&present, &missing])));

    assert_eq!(response.file_contexts.len(), 1);
    assert_eq!(
        response.file_contexts[0].content,
        Some(file_context_proto::Content::TextContent(
            "# Title\nbody\n".to_string()
        ))
    );
    assert_eq!(response.failed_files.len(), 1);
    assert_eq!(response.failed_files[0].path, missing.to_string_lossy());
}

#[test]
fn reads_non_utf8_file_as_binary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let bytes = vec![0xff, 0xfe, 0x00, 0x01];
    std::fs::write(&path, &bytes).unwrap();

    let response = futures::executor::block_on(read_file_context(request(&[&path])));

    assert!(response.failed_files.is_empty());
    assert_eq!(
        response.file_contexts[0].content,
        Some(file_context_proto::Content::BinaryContent(bytes))
    );
}
