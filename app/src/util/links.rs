use crate::channel::ChannelState;

/// Ferry's documentation: the README of its repository.
pub const USER_DOCS_URL: &str = "https://github.com/OrionZou/ferry#readme";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const GITHUB_ISSUES_URL: &str = "https://github.com/OrionZou/ferry/issues";
pub const PRIVACY_POLICY_URL: &str = "https://orionzou.github.io/ferry/privacy.html";

/// A new issue in Ferry's repository, with the version of Ferry and of the system filled in.
pub fn feedback_form_url() -> String {
    let mut url = url::Url::parse("https://github.com/OrionZou/ferry/issues/new")
        .expect("Should not fail to parse");
    let version = ChannelState::app_version().unwrap_or("unknown");
    let os = os_info::get();
    let body = format!(
        "\n\n---\nFerry {version}\n{} {}\n",
        os.os_type(),
        os.version()
    );
    url.query_pairs_mut().append_pair("body", &body);
    url.to_string()
}
