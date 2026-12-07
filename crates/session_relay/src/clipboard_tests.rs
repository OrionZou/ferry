use super::*;

#[test]
fn encodes_names_for_urls() {
    assert_eq!(encode("20261202-1.png"), "20261202-1.png");
    assert_eq!(encode("a b"), "a%20b");
    assert_eq!(encode("截图.png"), "%E6%88%AA%E5%9B%BE.png");
    assert_eq!(encode("\"a\",\"b\""), "%22a%22%2C%22b%22");
}

#[test]
fn reads_clipboard_rows() {
    let rows = serde_json::json!([
        {"name": "a.png", "size": 3, "sha256": "ab", "last_used": "2026-12-02T08:00:00+00:00"}
    ]);
    let items: Vec<ClipboardItem> = serde_json::from_value(rows).unwrap();
    assert_eq!(items[0].name, "a.png");
    assert_eq!(items[0].size, 3);
}

#[test]
fn rejects_names_that_reach_elsewhere() {
    assert!(check_name("ok.png").is_ok());
    assert!(check_name("../x").is_err());
    assert!(check_name(".hidden").is_err());
    assert!(check_name("").is_err());
}

/// Answers requests from a script, in order, and records them.
struct ScriptedClient {
    answers: std::sync::Mutex<std::collections::VecDeque<(u16, &'static str)>>,
    requests: std::sync::Mutex<Vec<(HttpMethod, String, String)>>,
}

impl crate::http::HttpClient for ScriptedClient {
    fn send<'a>(
        &'a self,
        request: HttpRequest,
    ) -> futures::future::BoxFuture<'a, Result<crate::http::HttpResponse, HttpError>> {
        let body = String::from_utf8(request.body.unwrap_or_default()).unwrap();
        self.requests
            .lock()
            .unwrap()
            .push((request.method, request.url, body));
        let (status, body) = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("an unexpected request");
        Box::pin(async move {
            Ok(crate::http::HttpResponse {
                status,
                body: body.as_bytes().to_vec(),
            })
        })
    }
}

fn scripted_backend(
    answers: Vec<(u16, &'static str)>,
) -> (Backend, std::sync::Arc<ScriptedClient>) {
    let client = std::sync::Arc::new(ScriptedClient {
        answers: std::sync::Mutex::new(answers.into()),
        requests: Default::default(),
    });
    let backend = Backend {
        client: client.clone(),
        project_url: "https://p".to_owned(),
        api_key: "key".to_owned(),
        access_token: std::sync::Arc::new(|| Box::pin(async { Ok("token".to_owned()) })),
    };
    (backend, client)
}

#[test]
fn deleting_an_account_empties_its_clipboard_folder_first() {
    let (backend, client) = scripted_backend(vec![
        (200, r#"[{"name": "a.png"}, {"name": "b c.txt"}]"#),
        (200, "[]"),
        (200, "[]"),
        (204, ""),
    ]);
    futures::executor::block_on(backend.delete_account("u1")).unwrap();

    let requests = client.requests.lock().unwrap();
    let summary: Vec<(HttpMethod, &str)> = requests
        .iter()
        .map(|(method, url, _)| (*method, url.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (
                HttpMethod::Post,
                "https://p/storage/v1/object/list/clipboard"
            ),
            (HttpMethod::Delete, "https://p/storage/v1/object/clipboard"),
            (
                HttpMethod::Post,
                "https://p/storage/v1/object/list/clipboard"
            ),
            (HttpMethod::Post, "https://p/rest/v1/rpc/delete_my_account"),
        ]
    );
    let list: Value = serde_json::from_str(&requests[0].2).unwrap();
    assert_eq!(list["prefix"], "u1");
    let delete: Value = serde_json::from_str(&requests[1].2).unwrap();
    assert_eq!(delete, json!({ "prefixes": ["u1/a.png", "u1/b c.txt"] }));
}

#[test]
fn an_account_is_not_deleted_when_its_files_could_not_be() {
    let (backend, client) = scripted_backend(vec![
        (200, r#"[{"name": "a.png"}]"#),
        (400, r#"{"error": "nope"}"#),
    ]);
    assert!(futures::executor::block_on(backend.delete_account("u1")).is_err());
    let requests = client.requests.lock().unwrap();
    assert!(requests
        .iter()
        .all(|(_, url, _)| !url.contains("delete_my_account")));
}
