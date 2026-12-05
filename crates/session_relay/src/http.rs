//! The HTTP requests the session service needs, behind a small trait so that each app can use
//! its own client: the desktop app its `http_client`, the iOS core plain `reqwest`.

use std::time::Duration;

use futures::future::BoxFuture;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Patch,
    Delete,
}

pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
}

pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Why a request got no complete answer.
#[derive(Debug)]
pub enum HttpError {
    /// The request did not get through, so nothing was done and it may be repeated.
    NotSent(anyhow::Error),
    /// The answer was cut short: the request may have been carried out.
    CutShort(anyhow::Error),
}

pub trait HttpClient: Send + Sync {
    fn send<'a>(&'a self, request: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, HttpError>>;
}

#[cfg(feature = "http_client")]
impl HttpClient for http_client::Client {
    fn send<'a>(&'a self, request: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, HttpError>> {
        use anyhow::anyhow;
        use futures::FutureExt as _;

        async move {
            let mut builder = match request.method {
                HttpMethod::Get => self.get(request.url),
                HttpMethod::Post => self.post(request.url),
                HttpMethod::Patch => self.patch(request.url),
                HttpMethod::Delete => self.delete(request.url),
            };
            for (name, value) in request.headers {
                builder = builder.header(name, value);
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            let response = builder
                .timeout(request.timeout)
                .send()
                .await
                .map_err(|error| HttpError::NotSent(anyhow!(error)))?;
            let status = response.status().as_u16();
            let body = response
                .bytes()
                .await
                .map_err(|error| HttpError::CutShort(anyhow!(error)))?;
            Ok(HttpResponse {
                status,
                body: body.to_vec(),
            })
        }
        .boxed()
    }
}
