//! Bounded private coordinator API; owns no database or endpoint secret.
use super::membership::{Acceptance, Proposal, canonical, endpoint, hex, random_id, unhex};
use iroh::SecretKey;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::Duration;

const READ_DOMAIN: &[u8] = b"linn mesh read v1\0";
const MAX_RESPONSE: usize = 512 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("mesh service is unavailable; the mutation outcome may be uncertain")]
    Unavailable,
    #[error("mesh membership changed; fetch verified history before retrying")]
    StaleHead,
    #[error("mesh service authorization denied")]
    Unauthorized,
    #[error("mesh service rejected the request (HTTP {0})")]
    Rejected(u16),
    #[error("invalid mesh service response: {0}")]
    Protocol(&'static str),
}
type Result<T> = std::result::Result<T, ControlError>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub version: u8,
    pub service: String,
    pub receipt_key: String,
}
#[derive(Serialize)]
struct ReadRequest<'a> {
    version: u8,
    service: &'a str,
    key: String,
    expires: u64,
    nonce: String,
    after: Option<&'a str>,
    invitation: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
}
#[derive(Serialize)]
struct SignedRead<'a> {
    request: ReadRequest<'a>,
    signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryPage {
    pub version: u8,
    pub head: String,
    pub events: Vec<Acceptance>,
    pub after: Option<String>,
    pub more: bool,
    #[serde(default, deserialize_with = "super::names::deserialize_map")]
    pub names: super::names::Names,
}

#[derive(Clone)]
pub struct ControlClient {
    origin: String,
    timeout: Duration,
}
impl ControlClient {
    pub fn new(origin: &str) -> crate::error::Result<Self> {
        Self::with_timeout(origin, Duration::from_secs(30))
    }

    pub(crate) fn for_sync(origin: &str) -> crate::error::Result<Self> {
        Self::with_timeout(origin, Duration::from_secs(5))
    }

    fn with_timeout(origin: &str, timeout: Duration) -> crate::error::Result<Self> {
        Ok(Self {
            origin: crate::storage::mesh::service_origin(origin)?,
            timeout,
        })
    }

    fn http(&self) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ControlError::Unavailable)
    }

    async fn response<T: DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T> {
        let mut response = request
            .send()
            .await
            .map_err(|_| ControlError::Unavailable)?;
        match response.status().as_u16() {
            200 => (),
            401 | 403 => return Err(ControlError::Unauthorized),
            409 => return Err(ControlError::StaleHead),
            429 | 500..=599 => return Err(ControlError::Unavailable),
            status @ 400..=499 => return Err(ControlError::Rejected(status)),
            _ => return Err(ControlError::Protocol("unexpected HTTP status")),
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(ControlError::Protocol("oversized body"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| ControlError::Unavailable)?
        {
            if body.len() + chunk.len() > MAX_RESPONSE {
                return Err(ControlError::Protocol("oversized body"));
            }
            body.extend_from_slice(&chunk);
        }
        let value: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| ControlError::Protocol("malformed JSON"))?;
        if canonical(&value).map_err(|_| ControlError::Protocol("invalid JSON"))? != body {
            return Err(ControlError::Protocol("canonical JSON required"));
        }
        serde_json::from_value(value).map_err(|_| ControlError::Protocol("malformed JSON"))
    }

    pub async fn service(&self) -> Result<Service> {
        let service: Service = self
            .response(self.http()?.get(format!("{}/v1/service", self.origin)))
            .await?;
        if service.version != 1
            || service.service != self.origin
            || unhex::<32>(&service.receipt_key).is_err()
        {
            return Err(ControlError::Protocol("service identity mismatch"));
        }
        Ok(service)
    }

    /// The caller persists this exact proposal before issuing the request and
    /// verifies the returned acceptance against its locally trusted history.
    pub async fn commit(&self, proposal: &Proposal) -> Result<Acceptance> {
        if proposal.event.service != self.origin {
            return Err(ControlError::Protocol("proposal names another service"));
        }
        let bytes = canonical(proposal).map_err(|_| ControlError::Protocol("invalid proposal"))?;
        let request = self
            .http()?
            .post(format!("{}/v1/events", self.origin))
            .header("content-type", "application/json")
            .body(bytes);
        let accepted: Acceptance = self.response(request).await?;
        if &accepted.proposal != proposal {
            return Err(ControlError::Protocol("receipt names another proposal"));
        }
        Ok(accepted)
    }

    pub async fn history(
        &self,
        key: &SecretKey,
        invitation: Option<&str>,
        after: Option<&str>,
        known_head: Option<&str>,
    ) -> Result<HistoryPage> {
        self.history_request(key, invitation, after, known_head, None, 1)
            .await
    }

    /// Optional display metadata uses a separate endpoint; only its absence permits fallback.
    pub async fn history_with_names(
        &self,
        key: &SecretKey,
        after: Option<&str>,
        known_head: Option<&str>,
        name: Option<&str>,
    ) -> Result<HistoryPage> {
        match self
            .history_request(key, None, after, known_head, name, 2)
            .await
        {
            Err(ControlError::Rejected(404)) => self.history(key, None, after, known_head).await,
            result => result,
        }
    }

    async fn history_request(
        &self,
        key: &SecretKey,
        invitation: Option<&str>,
        after: Option<&str>,
        known_head: Option<&str>,
        name: Option<&str>,
        version: u8,
    ) -> Result<HistoryPage> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| ControlError::Protocol("invalid local clock"))?
            .as_secs();
        let request = ReadRequest {
            version,
            service: &self.origin,
            key: endpoint(key),
            expires: now + 60,
            nonce: random_id(),
            after,
            invitation,
            name: name.filter(|name| super::names::valid(name) && after.is_none()),
        };
        let mut message = READ_DOMAIN.to_vec();
        message.extend(canonical(&request).map_err(|_| ControlError::Protocol("invalid request"))?);
        let signature = hex(&key.sign(&message).to_bytes());
        let bytes = canonical(&SignedRead { request, signature })
            .map_err(|_| ControlError::Protocol("invalid request"))?;
        let mut http = self
            .http()?
            .post(format!("{}/v{version}/history", self.origin))
            .header("content-type", "application/json")
            .body(bytes);
        if let Some(head) = known_head {
            http = http.header("x-linn-known-head", head);
        }
        let mut page: HistoryPage = self.response(http).await?;
        if version == 1 || after.is_some() {
            page.names.clear();
        }
        if page.version != version
            || page.events.len() > 16
            || unhex::<32>(&page.head).is_err()
            || page
                .after
                .as_ref()
                .is_some_and(|s| s.len() != 16 || !s.bytes().all(|b| b.is_ascii_digit()))
            || (page.more
                && page
                    .after
                    .as_deref()
                    .is_none_or(|cursor| after.is_some_and(|old| cursor <= old)))
        {
            return Err(ControlError::Protocol("invalid history page or cursor"));
        }
        Ok(page)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub(crate) struct Request {
        pub path: String,
        pub body: Value,
        pub headers: String,
    }

    pub(crate) async fn server(
        responses: Vec<(u16, Value)>,
    ) -> (String, tokio::task::JoinHandle<Vec<Request>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let running = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, response) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let (headers, body) = loop {
                    let mut chunk = [0; 4096];
                    let n = socket.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&chunk[..n]);
                    assert!(bytes.len() <= 64 * 1024);
                    if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = std::str::from_utf8(&bytes[..end]).unwrap();
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap();
                        if bytes.len() >= end + 4 + length {
                            break (
                                headers.to_owned(),
                                serde_json::from_slice(&bytes[end + 4..end + 4 + length]).unwrap(),
                            );
                        }
                    }
                };
                requests.push(Request {
                    path: headers.split_whitespace().nth(1).unwrap().to_owned(),
                    body,
                    headers,
                });
                let body = canonical(&response).unwrap();
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
                socket.write_all(&body).await.unwrap();
            }
            requests
        });
        (origin, running)
    }

    pub(crate) fn page(version: u8) -> Value {
        json!({"version":version,"head":"a".repeat(64),"events":[],"after":null,"more":false})
    }

    #[tokio::test]
    async fn names_fall_back_only_when_the_new_endpoint_is_missing() {
        let key = SecretKey::generate();
        let (origin, served) = server(vec![(404, json!({})), (200, page(1))]).await;
        let client = ControlClient::new(&origin).unwrap();
        let result = client
            .history_with_names(&key, None, Some(&"a".repeat(64)), Some("agent@host"))
            .await
            .unwrap();
        assert!(result.names.is_empty());
        let requests = served.await.unwrap();
        assert_eq!(requests[0].path, "/v2/history");
        assert_eq!(requests[0].body["request"]["name"], "agent@host");
        assert_eq!(requests[1].path, "/v1/history");
        assert!(requests[1].body["request"].get("name").is_none());
        assert!(
            requests
                .iter()
                .all(|request| request.headers.contains("x-linn-known-head:"))
        );
        for status in [400, 401, 403, 409, 429, 500] {
            let (origin, served) = server(vec![(status, json!({}))]).await;
            assert!(
                ControlClient::new(&origin)
                    .unwrap()
                    .history_with_names(&key, None, None, None)
                    .await
                    .is_err()
            );
            assert_eq!(served.await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn additive_response_fields_and_bad_labels_do_not_break_history() {
        let key = SecretKey::generate();
        let peer = endpoint(&SecretKey::generate());
        let mut response = page(2);
        response["names"] =
            json!({endpoint(&key):"agent@host", peer.clone():"bad\nlabel", "invalid-id":"forged"});
        response["future"] = json!({"optional":true});
        let (origin, served) = server(vec![(200, response)]).await;
        let result = ControlClient::new(&origin)
            .unwrap()
            .history_with_names(&key, None, None, Some("agent@host"))
            .await
            .unwrap();
        assert_eq!(
            result.names,
            super::super::names::Names::from([(endpoint(&key), "agent@host".into())])
        );
        let requests = served.await.unwrap();
        let mut message = READ_DOMAIN.to_vec();
        message.extend(canonical(&requests[0].body["request"]).unwrap());
        let signature = iroh::Signature::from_bytes(
            &unhex::<64>(requests[0].body["signature"].as_str().unwrap()).unwrap(),
        );
        key.public().verify(&message, &signature).unwrap();
    }
    #[tokio::test]
    async fn oversized_or_later_page_metadata_is_discarded_without_losing_history() {
        let key = SecretKey::generate();
        let oversized: serde_json::Map<String, Value> = (0..=super::super::membership::MAX_MEMBERS)
            .map(|i| (format!("{i:064x}"), json!("name@host")))
            .collect();
        let mut response = page(2);
        response["names"] = Value::Object(oversized);
        let (origin, served) = server(vec![(200, response)]).await;
        let result = ControlClient::new(&origin)
            .unwrap()
            .history_with_names(&key, None, None, None)
            .await
            .unwrap();
        assert!(result.names.is_empty());
        served.await.unwrap();
        let mut response = page(2);
        response["names"] = json!({endpoint(&key):"later@page"});
        let (origin, served) = server(vec![(200, response)]).await;
        let result = ControlClient::new(&origin)
            .unwrap()
            .history_with_names(&key, Some("0000000000000001"), None, None)
            .await
            .unwrap();
        assert!(result.names.is_empty());
        served.await.unwrap();
    }
}
