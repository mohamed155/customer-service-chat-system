use async_trait::async_trait;
use bytes::Bytes;
use outbound::{GuardError, GuardedClient};
use reqwest::{header, Method, StatusCode, Url};
use serde::Deserialize;

#[derive(Debug)]
pub struct MediaInfo {
    pub url: String,
    pub mime_type: String,
}

#[derive(Debug)]
pub enum SendError {
    WindowExpired,
    Unauthorized,
    Transient(String),
    /// Refused before anything was sent, by the circuit breaker or bulkhead in front of WhatsApp
    /// (MOH-40). Unlike `Transient` this is not a failed attempt: the work goes back in the queue.
    Refused(String),
    Other(String),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WindowExpired => write!(f, "messaging window expired"),
            Self::Unauthorized => write!(f, "unauthorized"),
            Self::Transient(msg) => write!(f, "transient error: {msg}"),
            Self::Refused(msg) => write!(f, "refused: {msg}"),
            Self::Other(msg) => write!(f, "error: {msg}"),
        }
    }
}

impl std::error::Error for SendError {}

#[async_trait]
pub trait WhatsAppApi: Send + Sync {
    async fn send_text(
        &self,
        access_token: &str,
        phone_number_id: &str,
        to_e164: &str,
        body: &str,
    ) -> Result<String, SendError>;

    async fn media_url(&self, access_token: &str, media_id: &str) -> Result<MediaInfo, SendError>;

    async fn download(&self, access_token: &str, url: &str) -> Result<Bytes, SendError>;

    /// False while calls to WhatsApp would be refused at once (the circuit is open). The workers
    /// then leave their queue alone instead of claiming work they can't do, so nothing is marked
    /// failed without a try and the queue drains once WhatsApp answers again.
    fn available(&self) -> bool {
        true
    }

    /// Like [`available`](Self::available), for the media worker: it also needs the download
    /// endpoint, which has its own circuit.
    fn media_available(&self) -> bool {
        self.available()
    }
}

/// Turn a failed HTTP call into a [`SendError`]. A request that could not even be built (an access
/// token with a control character is not a valid header value, a phone number ID that does not fit
/// in the URL) never left this process, so it says nothing about WhatsApp: it is `Other`, not
/// `Transient`, and never counts against the circuit breaker.
fn transport_error(e: reqwest::Error, what: &str) -> SendError {
    if e.is_builder() {
        SendError::Other(format!("{what}: request could not be built"))
    } else {
        SendError::Transient(format!("{what}: {e}"))
    }
}

fn media_transport_error(error: GuardError) -> SendError {
    match error {
        GuardError::Resolution | GuardError::Timeout | GuardError::Transport => {
            SendError::Transient(error.to_string())
        }
        _ => SendError::Other(error.to_string()),
    }
}

pub struct GraphWhatsAppApi {
    http: reqwest::Client,
    media_http: GuardedClient,
    base_url: String,
}

impl GraphWhatsAppApi {
    /// The Graph API at `graph.facebook.com`, called with `http`: a client built by
    /// `outbound::build`, so every call has a connect and a request timeout (MOH-82). A call that
    /// hangs fails as [`SendError::Transient`] and counts against the circuit breaker.
    pub fn new(http: reqwest::Client, media_http: GuardedClient) -> Self {
        Self {
            http,
            media_http,
            base_url: "https://graph.facebook.com/v23.0".into(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    // Graph supplies this URL. Preserve Meta's CDN redirects with a fresh guarded request at
    // each hop and strip the bearer token when the redirect changes origin.
    async fn media_response(
        &self,
        access_token: &str,
        url: &str,
    ) -> Result<reqwest::Response, SendError> {
        let mut target =
            Url::parse(url).map_err(|_| media_transport_error(GuardError::InvalidUrl))?;
        let mut token = Some(access_token);
        let mut redirects = 0;
        loop {
            let request = self
                .media_http
                .request(Method::GET, target.as_str())
                .map_err(media_transport_error)?;
            let request = match token {
                Some(token) => request.bearer_auth(token),
                None => request,
            };
            let response = request.send().await.map_err(media_transport_error)?;
            if !matches!(
                response.status(),
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                return Ok(response);
            }
            if redirects == 3 {
                return Err(SendError::Other("too many media redirects".into()));
            }

            let next = response
                .headers()
                .get(header::LOCATION)
                .and_then(|location| location.to_str().ok())
                .and_then(|location| target.join(location).ok())
                .ok_or_else(|| SendError::Other("invalid media redirect destination".into()))?;
            if next.origin() != target.origin() {
                token = None;
            }
            target = next;
            redirects += 1;
        }
    }

    async fn download_media(&self, access_token: &str, url: &str) -> Result<Bytes, SendError> {
        let response = self.media_response(access_token, url).await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(SendError::Unauthorized);
        }
        if status.is_server_error() {
            return Err(SendError::Transient(format!("download returned {status}")));
        }
        if !status.is_success() {
            return Err(SendError::Other(format!("download returned {status}")));
        }

        response
            .bytes()
            .await
            .map_err(|_| SendError::Transient("failed to read media body".into()))
    }
}

#[derive(Deserialize)]
struct SendTextResponse {
    messages: Vec<SendTextMessage>,
}

#[derive(Deserialize)]
struct SendTextMessage {
    id: String,
}

#[derive(Deserialize)]
struct MediaUrlResponse {
    url: String,
    mime_type: String,
}

#[async_trait]
impl WhatsAppApi for GraphWhatsAppApi {
    async fn send_text(
        &self,
        access_token: &str,
        phone_number_id: &str,
        to_e164: &str,
        body: &str,
    ) -> Result<String, SendError> {
        let url = format!("{}/{}/messages", self.base_url, phone_number_id);
        let payload = serde_json::json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "to": to_e164,
            "type": "text",
            "text": {
                "preview_url": false,
                "body": body,
            },
        });

        let response = self
            .http
            .post(&url)
            .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
            .json(&payload)
            .send()
            .await
            .map_err(|e| transport_error(e, "request failed"))?;

        let status = response.status();

        if status == 401 || status == 403 {
            return Err(SendError::Unauthorized);
        }

        if status.is_server_error() {
            return Err(SendError::Transient(format!("server returned {status}")));
        }

        if !status.is_success() {
            let body_text = response.text().await.unwrap_or_default();

            if body_text.contains("131047") {
                return Err(SendError::WindowExpired);
            }

            return Err(SendError::Other(format!("{status}: {body_text}")));
        }

        let send_resp: SendTextResponse = response
            .json()
            .await
            .map_err(|e| SendError::Other(format!("failed to parse response: {e}")))?;

        send_resp
            .messages
            .into_iter()
            .next()
            .map(|m| m.id)
            .ok_or_else(|| SendError::Other("no message id in response".into()))
    }

    async fn media_url(&self, access_token: &str, media_id: &str) -> Result<MediaInfo, SendError> {
        let url = format!("{}/{media_id}", self.base_url);

        let response = self
            .http
            .get(&url)
            .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
            .send()
            .await
            .map_err(|e| transport_error(e, "request failed"))?;

        let status = response.status();

        if status == 401 || status == 403 {
            return Err(SendError::Unauthorized);
        }

        if status.is_server_error() {
            return Err(SendError::Transient(format!(
                "media lookup returned {status}"
            )));
        }

        if !status.is_success() {
            let body_text = response.text().await.unwrap_or_default();
            return Err(SendError::Other(format!("{status}: {body_text}")));
        }

        let media: MediaUrlResponse = response
            .json()
            .await
            .map_err(|e| SendError::Other(format!("failed to parse media response: {e}")))?;

        Ok(MediaInfo {
            url: media.url,
            mime_type: media.mime_type,
        })
    }

    async fn download(&self, access_token: &str, url: &str) -> Result<Bytes, SendError> {
        tokio::time::timeout(
            self.media_http.request_timeout(),
            self.download_media(access_token, url),
        )
        .await
        .map_err(|_| media_transport_error(GuardError::Timeout))?
    }
}

pub struct MockWhatsAppApi {
    send_text_responses: std::sync::Mutex<Vec<Result<String, SendError>>>,
    media_url_responses: std::sync::Mutex<Vec<Result<MediaInfo, SendError>>>,
    download_responses: std::sync::Mutex<Vec<Result<Bytes, SendError>>>,
}

impl Default for MockWhatsAppApi {
    fn default() -> Self {
        Self::new()
    }
}

impl MockWhatsAppApi {
    pub fn new() -> Self {
        Self {
            send_text_responses: std::sync::Mutex::new(Vec::new()),
            media_url_responses: std::sync::Mutex::new(Vec::new()),
            download_responses: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn push_send_text(&self, result: Result<String, SendError>) {
        self.send_text_responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(result);
    }

    pub fn push_media_url(&self, result: Result<MediaInfo, SendError>) {
        self.media_url_responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(result);
    }

    pub fn push_download(&self, result: Result<Bytes, SendError>) {
        self.download_responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(result);
    }
}

#[async_trait]
impl WhatsAppApi for MockWhatsAppApi {
    async fn send_text(
        &self,
        _access_token: &str,
        _phone_number_id: &str,
        _to_e164: &str,
        _body: &str,
    ) -> Result<String, SendError> {
        self.send_text_responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .unwrap_or_else(|| {
                Err(SendError::Other(
                    "no mock response configured for send_text".into(),
                ))
            })
    }

    async fn media_url(
        &self,
        _access_token: &str,
        _media_id: &str,
    ) -> Result<MediaInfo, SendError> {
        self.media_url_responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .unwrap_or_else(|| {
                Err(SendError::Other(
                    "no mock response configured for media_url".into(),
                ))
            })
    }

    async fn download(&self, _access_token: &str, _url: &str) -> Result<Bytes, SendError> {
        self.download_responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .unwrap_or_else(|| {
                Err(SendError::Other(
                    "no mock response configured for download".into(),
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_send_error_window_expired() {
        let err = SendError::WindowExpired;
        assert_eq!(format!("{err}"), "messaging window expired");
    }

    #[test]
    fn display_send_error_unauthorized() {
        let err = SendError::Unauthorized;
        assert_eq!(format!("{err}"), "unauthorized");
    }

    #[test]
    fn display_send_error_transient() {
        let err = SendError::Transient("timeout".into());
        assert_eq!(format!("{err}"), "transient error: timeout");
    }

    #[test]
    fn display_send_error_other() {
        let err = SendError::Other("something broke".into());
        assert_eq!(format!("{err}"), "error: something broke");
    }

    #[test]
    fn mock_send_text_returns_configured_value() {
        let mock = MockWhatsAppApi::new();
        mock.push_send_text(Ok("wamid.abc123".into()));
        let result = mock.send_text("tok", "pid", "+15551234567", "hello");
        let id = futures::executor::block_on(result).unwrap();
        assert_eq!(id, "wamid.abc123");
    }

    #[test]
    fn mock_send_text_returns_error_when_empty() {
        let mock = MockWhatsAppApi::new();
        let result = mock.send_text("tok", "pid", "+15551234567", "hello");
        let err = futures::executor::block_on(result).unwrap_err();
        assert!(matches!(err, SendError::Other(_)));
    }

    #[test]
    fn mock_media_url_returns_configured_value() {
        let mock = MockWhatsAppApi::new();
        mock.push_media_url(Ok(MediaInfo {
            url: "https://cdn.example.com/media.jpg".into(),
            mime_type: "image/jpeg".into(),
        }));
        let result = mock.media_url("tok", "media123");
        let info = futures::executor::block_on(result).unwrap();
        assert_eq!(info.url, "https://cdn.example.com/media.jpg");
        assert_eq!(info.mime_type, "image/jpeg");
    }

    #[test]
    fn mock_download_returns_configured_value() {
        let mock = MockWhatsAppApi::new();
        mock.push_download(Ok(Bytes::from("binary data")));
        let result = mock.download("tok", "https://cdn.example.com/media.jpg");
        let data = futures::executor::block_on(result).unwrap();
        assert_eq!(data, Bytes::from("binary data"));
    }

    #[test]
    fn error_impl_send_sync() {
        fn assert_send<T: Send + Sync>() {}
        assert_send::<SendError>();
    }

    #[test]
    fn trait_impl_send_sync() {
        fn assert_send<T: Send + Sync>() {}
        assert_send::<&dyn WhatsAppApi>();
    }

    #[tokio::test]
    async fn download_refuses_non_public_media_destinations() {
        let settings = outbound::HttpSettings::default();
        let api = GraphWhatsAppApi::new(
            outbound::build(&settings).unwrap(),
            outbound::build_guarded(&settings).unwrap(),
        );
        let error = api
            .download("test-token", "https://[::ffff:7f00:1]/media")
            .await
            .unwrap_err();
        assert!(matches!(error, SendError::Other(message)
                if message == GuardError::Restricted.to_string()));
    }

    #[tokio::test]
    async fn media_redirects_are_revalidated_before_a_new_request() {
        use wiremock::matchers::{header, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(path("/media"))
            .respond_with(ResponseTemplate::new(308).insert_header("location", "/content"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/content"))
            .and(header("authorization", "Bearer fixture"))
            .respond_with(ResponseTemplate::new(200).set_body_string("media content"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/refused"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", "https://[::ffff:7f00:1]/"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let settings = outbound::HttpSettings::default();
        let api = GraphWhatsAppApi::new(
            outbound::build(&settings).unwrap(),
            outbound::build_guarded_for_loopback_tests(&settings, *server.address()).unwrap(),
        );

        let data = api
            .download("fixture", &format!("{}/media", server.uri()))
            .await
            .unwrap();
        assert_eq!(data, "media content");
        let error = api
            .download("fixture", &format!("{}/refused", server.uri()))
            .await
            .unwrap_err();
        assert!(matches!(error, SendError::Other(message)
            if message == GuardError::Restricted.to_string()));
    }
}
