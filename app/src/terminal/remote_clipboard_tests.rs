use warpui::clipboard::ImageData;

use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferry-clipboard-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn image(data: &[u8]) -> ClipboardContent {
    ClipboardContent {
        images: Some(vec![ImageData {
            data: data.to_vec(),
            mime_type: "image/png".to_owned(),
            filename: None,
        }]),
        ..ClipboardContent::plain_text(String::new())
    }
}

#[test]
fn text_pastes_as_text() {
    let dir = temp_dir("text");
    assert_eq!(
        store_in(&dir, &ClipboardContent::plain_text("hello".to_owned())),
        Paste::Text
    );
}

#[test]
fn an_image_goes_into_the_folder_once() {
    let dir = temp_dir("image");
    let Paste::Files(names) = store_in(&dir, &image(b"png one")) else {
        panic!("not stored");
    };
    assert_eq!(names.len(), 1);
    assert!(names[0].ends_with("-screenshot.png"), "{names:?}");
    assert_eq!(fs::read(dir.join(&names[0])).unwrap(), b"png one");
    // The same image pasted again is the same file.
    assert_eq!(store_in(&dir, &image(b"png one")), Paste::Files(names));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn too_large_files_are_refused() {
    let dir = temp_dir("large");
    let data = vec![0u8; (MAX_FILE_BYTES + 1) as usize];
    assert_eq!(
        store_in(&dir, &image(&data)),
        Paste::TooLarge("screenshot.png".to_owned())
    );
}

#[test]
fn the_least_recently_used_go_first() {
    let dir = temp_dir("room");
    fs::create_dir_all(&dir).unwrap();
    let ten_mb = vec![1u8; 10 << 20];
    for (index, name) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
        let path = dir.join(name);
        fs::write(&path, &ten_mb).unwrap();
        let used = SystemTime::now() - std::time::Duration::from_secs(600 - index as u64 * 60);
        fs::File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .set_modified(used)
            .unwrap();
    }
    make_room(&dir, &[]);
    let mut left: Vec<_> = existing_files(&dir)
        .into_iter()
        .map(|file| file.name)
        .collect();
    left.sort();
    assert_eq!(left, ["b", "c", "d", "e", "f"]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn names_can_be_typed_unquoted() {
    assert_eq!(safe_name("my shot (1).png"), "my_shot__1_.png");
    assert_eq!(safe_name("截图 2026.png"), "截图_2026.png");
    assert_eq!(safe_name("../../etc"), "_.._etc");
    assert_eq!(with_suffix("a.png", 2), "a-2.png");
    assert_eq!(
        paste_request(&["a.png".to_owned(), "b.txt".to_owned()]),
        b"\x1b]6974;paste;a.png;b.txt\x07"
    );
    assert_eq!(
        shell_paths(&["a.png".to_owned()]),
        "~/.ferry-remote/clipboard/a.png"
    );
}

#[test]
fn received_files_go_into_the_folder_under_safe_names() {
    let dir = temp_dir("received");
    let Paste::Files(names) = store_received_in(
        &dir,
        vec![
            ("报告 final.pdf".to_owned(), b"pdf".to_vec()),
            ("a.png".to_owned(), b"png".to_vec()),
        ],
    ) else {
        panic!("the files are kept");
    };
    assert_eq!(names.len(), 2);
    assert!(names[0].ends_with("-报告_final.pdf"), "{}", names[0]);
    assert_eq!(fs::read(dir.join(&names[1])).unwrap(), b"png");

    // The same contents again reuse the file.
    let Paste::Files(again) = store_received_in(&dir, vec![("b.png".to_owned(), b"png".to_vec())])
    else {
        panic!("the file is kept");
    };
    assert_eq!(again, vec![names[1].clone()]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn received_files_over_the_limit_are_refused() {
    let dir = temp_dir("received-large");
    let data = vec![0; MAX_FILE_BYTES as usize + 1];
    assert_eq!(
        store_received_in(&dir, vec![("big.bin".to_owned(), data)]),
        Paste::TooLarge("big.bin".to_owned())
    );
    assert_eq!(store_received_in(&dir, Vec::new()), Paste::Text);
}

#[test]
fn local_paths_are_quoted_when_the_folder_needs_it() {
    let names = vec!["a.png".to_owned()];
    assert_eq!(
        local_paths_in(Path::new("/home/me/.ferry/clipboard"), &names),
        vec!["/home/me/.ferry/clipboard/a.png".to_owned()]
    );
    assert_eq!(
        local_paths_in(Path::new("/Users/Jo Smith/it's/clipboard"), &names),
        vec!["'/Users/Jo Smith/it'\\''s/clipboard/a.png'".to_owned()]
    );
    assert_eq!(
        host_paths(&names),
        vec!["~/.ferry-remote/clipboard/a.png".to_owned()]
    );
}
