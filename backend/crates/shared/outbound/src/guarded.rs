use std::error::Error;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Method, Response, Url};
use url::Host;

use crate::ip_policy::is_restricted;
use crate::{client_builder, BuildError, HttpSettings, Redirects};

/// Public errors intentionally omit hosts, URLs, credentials and raw transport diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardError {
    InvalidUrl,
    HttpsRequired,
    UserInfo,
    Restricted,
    Resolution,
    InvalidRequest,
    Timeout,
    Transport,
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidUrl => "invalid endpoint URL",
            Self::HttpsRequired => "endpoint URL must use HTTPS",
            Self::UserInfo => "endpoint URL must not contain credentials",
            Self::Restricted => "endpoint destination is not permitted",
            Self::Resolution => "could not resolve endpoint destination",
            Self::InvalidRequest => "invalid outbound request",
            Self::Timeout => "outbound request timed out",
            Self::Transport => "outbound request failed",
        })
    }
}

impl Error for GuardError {}

impl From<reqwest::Error> for GuardError {
    fn from(error: reqwest::Error) -> Self {
        let mut source = error.source();
        while let Some(cause) = source {
            if let Some(guard) = cause.downcast_ref::<Self>() {
                return *guard;
            }
            source = cause.source();
        }
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_builder() {
            Self::InvalidRequest
        } else {
            Self::Transport
        }
    }
}

#[derive(Clone, Copy, Default)]
struct AddressPolicy {
    #[cfg(any(test, feature = "test-support"))]
    loopback_fixture: Option<SocketAddr>,
}

impl AddressPolicy {
    fn allows(self, ip: IpAddr) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.loopback_fixture.is_some_and(|addr| addr.ip() == ip) {
            return true;
        }
        !is_restricted(ip)
    }

    fn permits_http(self, url: &Url) -> bool {
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = url;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(addr) = self.loopback_fixture {
            let host = match addr.ip() {
                IpAddr::V4(ip) => Host::Ipv4(ip),
                IpAddr::V6(ip) => Host::Ipv6(ip),
            };
            return url.host() == Some(host) && url.port_or_known_default() == Some(addr.port());
        }
        false
    }

    fn check_url(self, input: &str) -> Result<Url, GuardError> {
        let url = Url::parse(input).map_err(|_| GuardError::InvalidUrl)?;
        if url.scheme() != "https" && !(url.scheme() == "http" && self.permits_http(&url)) {
            return Err(GuardError::HttpsRequired);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(GuardError::UserInfo);
        }
        match url.host().ok_or(GuardError::InvalidUrl)? {
            Host::Ipv4(ip) => self.check_ip(ip.into())?,
            Host::Ipv6(ip) => self.check_ip(ip.into())?,
            Host::Domain(host) => {
                let unrooted = host.trim_end_matches('.');
                if unrooted == "localhost" || unrooted.ends_with(".localhost") {
                    tracing::warn!("outbound guard refused a localhost name");
                    return Err(GuardError::Restricted);
                }
            }
        }
        Ok(url)
    }

    fn check_ip(self, ip: IpAddr) -> Result<(), GuardError> {
        if self.allows(ip) {
            return Ok(());
        }
        tracing::warn!(%ip, "outbound guard refused an address");
        Err(GuardError::Restricted)
    }
}

struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((name.as_str().to_owned(), 0)).await?;
            Ok(Box::new(addrs) as Addrs)
        })
    }
}

struct CheckedResolver {
    inner: Arc<dyn Resolve>,
    policy: AddressPolicy,
}

impl CheckedResolver {
    async fn checked_addrs(&self, name: Name) -> Result<Vec<SocketAddr>, GuardError> {
        let addrs: Vec<_> = self
            .inner
            .resolve(name)
            .await
            .map_err(|_| {
                tracing::debug!("outbound DNS lookup failed");
                GuardError::Resolution
            })?
            .collect();
        if addrs.is_empty() {
            return Err(GuardError::Resolution);
        }
        // Check the whole answer before returning any address to the connector.
        for addr in &addrs {
            self.policy.check_ip(addr.ip())?;
        }
        Ok(addrs)
    }
}

impl Resolve for CheckedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = Self {
            inner: Arc::clone(&self.inner),
            policy: self.policy,
        };
        Box::pin(async move {
            let addrs = resolver.checked_addrs(name).await?;
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Validate a prospective endpoint before saving it. The runtime client independently enforces
/// the policy on each request URL and every new connection.
pub async fn validate_endpoint(input: &str) -> Result<(), GuardError> {
    validate_with_resolver(input, Arc::new(SystemResolver)).await
}

async fn validate_with_resolver(input: &str, inner: Arc<dyn Resolve>) -> Result<(), GuardError> {
    let policy = AddressPolicy::default();
    let url = policy.check_url(input)?;
    if let Some(Host::Domain(host)) = url.host() {
        let name = host.parse().map_err(|_| GuardError::InvalidUrl)?;
        let resolver = CheckedResolver { inner, policy };
        tokio::time::timeout(
            HttpSettings::default().connect_timeout,
            resolver.checked_addrs(name),
        )
        .await
        .map_err(|_| GuardError::Resolution)??;
    }
    Ok(())
}

/// A pooled HTTPS client for untrusted destinations. Keep this type at the call site so IP
/// literals also go through the guard. Cloning shares the connection pool.
#[derive(Clone)]
pub struct GuardedClient {
    client: reqwest::Client,
    policy: AddressPolicy,
    request_timeout: Duration,
}

impl GuardedClient {
    /// The configured total budget. Callers making multiple guarded requests for a single
    /// operation can use it to bound the operation as a whole.
    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    pub fn request(&self, method: Method, url: &str) -> Result<GuardedRequest, GuardError> {
        let url = self.policy.check_url(url)?;
        Ok(GuardedRequest(self.client.request(method, url)))
    }
}

/// A request whose destination has been checked for scheme, userinfo and IP literals. When a new
/// connection is needed, DNS is checked inside the connector.
pub struct GuardedRequest(reqwest::RequestBuilder);

impl GuardedRequest {
    pub fn bearer_auth(self, token: impl fmt::Display) -> Self {
        Self(self.0.bearer_auth(token))
    }

    pub fn json(self, payload: &impl serde::Serialize) -> Self {
        Self(self.0.json(payload))
    }

    pub async fn send(self) -> Result<Response, GuardError> {
        self.0.send().await.map_err(GuardError::from)
    }
}

/// Build a strictly guarded client. A normal forward proxy would resolve the destination again
/// during CONNECT, so this client ignores system and environment proxy settings.
pub fn build_guarded(settings: &HttpSettings) -> Result<GuardedClient, BuildError> {
    build_with_policy(
        settings,
        Arc::new(SystemResolver),
        AddressPolicy::default(),
        true,
    )
}

fn build_with_policy(
    settings: &HttpSettings,
    inner: Arc<dyn Resolve>,
    policy: AddressPolicy,
    https_only: bool,
) -> Result<GuardedClient, BuildError> {
    if settings.redirects != Redirects::None {
        return Err(BuildError::InvalidSettings(
            "guarded clients cannot follow redirects".into(),
        ));
    }
    let client = client_builder(settings)?
        .https_only(https_only)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .dns_resolver(Arc::new(CheckedResolver { inner, policy }))
        .build()
        .map_err(BuildError::Client)?;
    Ok(GuardedClient {
        client,
        policy,
        request_timeout: settings.request_timeout,
    })
}

/// Inject a resolver while still applying the full production policy. Integration tests only.
#[cfg(feature = "test-support")]
pub fn build_guarded_with_test_resolver(
    settings: &HttpSettings,
    inner: Arc<dyn Resolve>,
) -> Result<GuardedClient, BuildError> {
    build_with_policy(settings, inner, AddressPolicy::default(), true)
}

/// Check registration against fixture DNS answers while still applying the production policy.
#[cfg(feature = "test-support")]
pub async fn validate_endpoint_with_test_resolver(
    input: &str,
    inner: Arc<dyn Resolve>,
) -> Result<(), GuardError> {
    validate_with_resolver(input, inner).await
}

/// Allow a single HTTP loopback fixture in an integration test.
#[cfg(feature = "test-support")]
pub fn build_guarded_for_loopback_tests(
    settings: &HttpSettings,
    addr: SocketAddr,
) -> Result<GuardedClient, BuildError> {
    if !addr.ip().is_loopback() {
        return Err(BuildError::InvalidSettings(
            "fixture must be on loopback".into(),
        ));
    }
    build_with_policy(
        settings,
        Arc::new(SystemResolver),
        AddressPolicy {
            loopback_fixture: Some(addr),
        },
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use tokio::net::TcpListener;
    use tokio_rustls::{rustls, LazyConfigAcceptor};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct DnsAnswers(Mutex<VecDeque<Vec<SocketAddr>>>);

    impl Resolve for DnsAnswers {
        fn resolve(&self, name: Name) -> Resolving {
            assert_eq!(name.as_str(), "service.example");
            let answer = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected lookup");
            Box::pin(async move { Ok(Box::new(answer.into_iter()) as Addrs) })
        }
    }

    #[test]
    fn url_checks_validate_normalized_hosts() {
        let strict = AddressPolicy::default();
        for (url, expected) in [
            ("http://example.com/", GuardError::HttpsRequired),
            ("https://", GuardError::InvalidUrl),
            ("https://evil@127.0.0.1/", GuardError::UserInfo),
            ("https://user:secret@example.com/", GuardError::UserInfo),
            ("https://[::ffff:7f00:1]/", GuardError::Restricted),
            ("https://2130706433/", GuardError::Restricted),
            ("https://0177.0.0.1/", GuardError::Restricted),
            ("https://0x7f000001/", GuardError::Restricted),
            ("https://127.0.0.1./", GuardError::Restricted),
            ("https://LOCALHOST./", GuardError::Restricted),
            ("https://tenant.localhost/", GuardError::Restricted),
            ("https://localhost/", GuardError::Restricted),
        ] {
            assert_eq!(strict.check_url(url), Err(expected), "{url}");
        }

        for (input, host) in [
            ("HTTPS://EXAMPLE.COM./", "example.com."),
            ("https://bücher.example/", "xn--bcher-kva.example"),
            ("https://xn--bcher-kva.example/", "xn--bcher-kva.example"),
            ("https://8.8.8.8/", "8.8.8.8"),
        ] {
            assert_eq!(strict.check_url(input).unwrap().host_str(), Some(host));
        }
    }

    #[test]
    fn guarded_requests_reject_ip_literals_before_using_the_connector() {
        let client = build_guarded(&HttpSettings::default()).unwrap();
        assert!(matches!(
            client.request(Method::GET, "https://[fd00:ec2::254]/"),
            Err(GuardError::Restricted)
        ));
        assert!(
            build_guarded(&HttpSettings::default().with_redirects(Redirects::Limited(1))).is_err()
        );
    }

    #[tokio::test]
    async fn the_resolver_returns_the_checked_public_answer_and_refuses_later_restricted_answers() {
        let public = "8.8.8.8:0".parse().unwrap();
        let internal = "127.0.0.1:0".parse().unwrap();
        let metadata = "169.254.169.254:0".parse().unwrap();
        let resolver = CheckedResolver {
            inner: Arc::new(DnsAnswers(Mutex::new(VecDeque::from([
                vec![public],
                vec![internal],
                vec![public, metadata],
                vec![],
            ])))),
            policy: AddressPolicy::default(),
        };
        let lookup = || resolver.resolve("service.example".parse().unwrap());
        assert_eq!(lookup().await.unwrap().collect::<Vec<_>>(), [public]);
        for expected in [
            GuardError::Restricted,
            GuardError::Restricted,
            GuardError::Resolution,
        ] {
            let error = match lookup().await {
                Ok(_) => panic!("unexpected DNS success"),
                Err(error) => error,
            };
            assert_eq!(error.downcast_ref::<GuardError>(), Some(&expected));
        }
    }

    #[tokio::test]
    async fn connector_uses_first_checked_socket_and_keeps_hostname_for_tls() {
        let accepted = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fixture = accepted.local_addr().unwrap();
        let timeout = HttpSettings::from_millis(1_000, 2_000);
        let resolver = Arc::new(DnsAnswers(Mutex::new(VecDeque::from([
            vec![fixture],
            vec!["169.254.169.254:0".parse().unwrap()],
        ]))));
        let client = build_with_policy(
            &timeout,
            resolver.clone(),
            AddressPolicy {
                loopback_fixture: Some(fixture),
            },
            true,
        )
        .unwrap();
        let request = client
            .request(
                Method::GET,
                &format!("https://service.example:{}/", fixture.port()),
            )
            .unwrap();
        assert_eq!(
            request
                .0
                .try_clone()
                .unwrap()
                .build()
                .unwrap()
                .url()
                .host_str(),
            Some("service.example"),
        );
        let tls_hello = async {
            let (socket, _) = accepted.accept().await.unwrap();
            let hello = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), socket)
                .await
                .unwrap();
            assert_eq!(hello.client_hello().server_name(), Some("service.example"));
        };
        let (response, observed) = tokio::join!(
            request.send(),
            tokio::time::timeout(Duration::from_secs(3), tls_hello)
        );
        observed.expect("the connection reached the checked fixture");
        assert!(
            matches!(response, Err(GuardError::Transport)),
            "the fixture stops after ClientHello"
        );
        assert_eq!(resolver.0.lock().unwrap().len(), 1, "no second lookup");
    }

    #[tokio::test]
    async fn guarded_client_returns_redirect_without_using_internal_location() {
        let server = MockServer::start().await;
        Mock::given(path("/tool"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/internal", server.uri())),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/internal"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        let settings = HttpSettings::default();
        let client = build_with_policy(
            &settings,
            Arc::new(SystemResolver),
            AddressPolicy {
                loopback_fixture: Some(*server.address()),
            },
            false,
        )
        .unwrap();
        let response = client
            .request(Method::GET, &format!("{}/tool", server.uri()))
            .unwrap()
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    }
}
