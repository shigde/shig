use crate::{
    api::admin::require_admin,
    models::{
        auth::session::Session,
        error::ApiError,
        federation::{
            actors::{ActorKind, RemoteActor},
            context::FederationContext,
        },
        http::response::Body,
    },
};
use activitypub_federation::{
    config::FederationConfig, fetch::webfinger::webfinger_resolve_actor, traits::Actor,
};
use actix_web::{get, web, HttpResponse};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{io, net::IpAddr, sync::Arc, time::Duration};
use url::Url;

pub(super) const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
pub(crate) const APPLICATION_REL: &str = "https://www.w3.org/ns/activitystreams#Application";

#[derive(Deserialize)]
pub struct SearchQuery {
    domain: String,
}

#[derive(Serialize)]
pub(super) struct Server {
    pub name: String,
    pub domain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor_id: Option<Url>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
}

#[derive(Deserialize)]
struct Discovery {
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    rel: String,
    href: Url,
}

#[derive(Deserialize)]
struct NodeInfo {
    protocols: Vec<String>,
    #[serde(default)]
    software: Software,
    #[serde(default)]
    metadata: Metadata,
    #[serde(skip)]
    instance_actor: Option<Url>,
}

#[derive(Default, Deserialize)]
struct Software {
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    node_name: Option<String>,
}

#[get("/federation/search")]
pub async fn search(
    session: web::ReqData<Session>,
    query: web::Query<SearchQuery>,
    config: web::Data<Option<FederationConfig<FederationContext>>>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    let server = if query.domain.contains('@') {
        let (username, domain) =
            account_handle(&query.domain).ok_or_else(|| ApiError::BadRequest {
                error_message: "Enter a handle such as user@example.org".into(),
            })?;
        let config = config
            .get_ref()
            .as_ref()
            .ok_or_else(|| ApiError::ServiceUnavailable {
                error_message: "Federation is disabled".into(),
            })?;
        lookup_handle(username, domain, config).await?
    } else {
        let base = domain_url(&query.domain).ok_or_else(|| ApiError::BadRequest {
            error_message: "Enter a public domain such as example.org".into(),
        })?;
        lookup(base).await?
    };
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", server)))
}

fn account_handle(input: &str) -> Option<(&str, String)> {
    let input = input.trim();
    let (name, domain) = input.strip_prefix('@').unwrap_or(input).split_once('@')?;
    if name.is_empty()
        || name.len() > 255
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        || domain != domain.trim()
    {
        return None;
    }
    Some((name, domain_url(domain)?.host_str()?.to_owned()))
}

struct PublicDns;

impl reqwest::dns::Resolve for PublicDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addresses: Vec<_> = tokio::net::lookup_host((name.as_str(), 443))
                .await?
                .collect();
            if addresses.is_empty()
                || addresses
                    .iter()
                    .any(|address| !public_address(address.ip()))
            {
                return Err(
                    io::Error::other("Federation lookup requires public DNS addresses").into(),
                );
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

struct PublicFederationRequest;

#[async_trait::async_trait]
impl reqwest_middleware::Middleware for PublicFederationRequest {
    async fn handle(
        &self,
        request: reqwest::Request,
        extensions: &mut http::Extensions,
        next: reqwest_middleware::Next<'_>,
    ) -> reqwest_middleware::Result<reqwest::Response> {
        let url = request.url();
        if url.scheme() != "https"
            || url.port().is_some()
            || url.domain().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(reqwest_middleware::Error::Middleware(anyhow::anyhow!(
                "Federation lookup requires a public HTTPS domain"
            )));
        }
        next.run(request, extensions).await
    }
}

async fn lookup_handle(
    username: &str,
    domain: String,
    config: &FederationConfig<FederationContext>,
) -> Result<Server, ApiError> {
    // Validate the destination at connection time, including actor links on a different host.
    let client = reqwest::Client::builder()
        .dns_resolver(Arc::new(PublicDns))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(TIMEOUT)
        .user_agent(concat!("Shig/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| unavailable())?;
    let client = reqwest_middleware::ClientBuilder::new(client)
        .with(PublicFederationRequest)
        .build();
    let data = config.to_request_data();
    let resolver = FederationConfig::builder()
        .domain(data.domain())
        .app_data(data.app_data().clone())
        .client(client)
        .build()
        .await
        .map_err(|_| unavailable())?;
    let data = resolver.to_request_data();
    let handle = format!("{username}@{domain}");
    let result: Result<RemoteActor, _> =
        tokio::time::timeout(TIMEOUT, webfinger_resolve_actor(&handle, &data))
            .await
            .map_err(|_| unavailable())?;
    let actor = result.map_err(|_| ApiError::NotFound {
        error_message: "Could not resolve an ActivityPub actor for this handle".into(),
    })?;
    if !actor.is_application() {
        return Err(missing_actor());
    }
    let base = domain_url(&domain).expect("validated handle domain");
    let (mut server, instance_actor, _) =
        tokio::time::timeout(TIMEOUT, resolve_follow_target(&base))
            .await
            .map_err(|_| unavailable())??;
    if actor.id() != instance_actor {
        return Err(missing_actor());
    }
    server.actor_id = Some(instance_actor);
    server.handle = Some(handle);
    Ok(server)
}

pub(super) fn domain_url(input: &str) -> Option<Url> {
    let domain = input.trim().trim_end_matches('.');
    if domain.is_empty()
        || domain.len() > 253
        || domain
            .chars()
            .any(|c| !c.is_alphanumeric() && c != '.' && c != '-')
    {
        return None;
    }
    let url = Url::parse(&format!("https://{domain}/")).ok()?;
    match url.host()? {
        url::Host::Domain(host)
            if host.len() <= 253
                && host.contains('.')
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                }) =>
        {
            Some(url)
        }
        _ => None,
    }
}

pub(crate) async fn public_client(domain: &str) -> Result<reqwest::Client, ApiError> {
    let addresses: Vec<_> = tokio::net::lookup_host((domain, 443))
        .await
        .map_err(|_| unavailable())?
        .collect();
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| !public_address(address.ip()))
    {
        return Err(unavailable());
    }
    // Pin the checked DNS results for both requests. Redirects and proxies would bypass this check.
    reqwest::Client::builder()
        .resolve_to_addrs(domain, &addresses)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(TIMEOUT)
        .user_agent(concat!("Shig/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| unavailable())
}

async fn lookup(base: Url) -> Result<Server, ApiError> {
    let domain = base.host_str().expect("validated domain");
    let (client, info) = tokio::time::timeout(TIMEOUT, async {
        let client = public_client(domain).await?;
        let info = node_info(&client, &base).await?;
        Ok::<_, ApiError>((client, info))
    })
    .await
    .map_err(|_| unavailable())??;
    let mut server = server_from_info(domain, &info);
    if let Ok(Ok(actor)) = tokio::time::timeout(
        Duration::from_secs(3),
        resolve_instance_actor(&client, &base, &info),
    )
    .await
    {
        server.actor_id = Some(actor.id);
    }
    Ok(server)
}

async fn node_info(client: &reqwest::Client, base: &Url) -> Result<NodeInfo, ApiError> {
    let discovery: Discovery = document(
        client,
        base.join("/.well-known/nodeinfo").expect("fixed path"),
    )
    .await?;
    let advertised_actor = advertised_instance_actor(base, &discovery);
    let link = discovery
        .links
        .into_iter()
        .find(|link| {
            matches!(
                link.rel.as_str(),
                "http://nodeinfo.diaspora.software/ns/schema/2.0"
                    | "http://nodeinfo.diaspora.software/ns/schema/2.1"
            ) && link.href.origin() == base.origin()
                && link.href.username().is_empty()
                && link.href.password().is_none()
        })
        .ok_or_else(not_found)?;
    let mut info: NodeInfo = document(client, link.href).await?;
    if !info
        .protocols
        .iter()
        .any(|protocol| protocol.eq_ignore_ascii_case("activitypub"))
    {
        return Err(not_found());
    }
    info.instance_actor = advertised_actor;
    Ok(info)
}

fn advertised_instance_actor(base: &Url, discovery: &Discovery) -> Option<Url> {
    let mut actors = discovery
        .links
        .iter()
        .filter(|link| link.rel == APPLICATION_REL);
    let first = &actors.next()?.href;
    if actors.next().is_some() || !same_origin_endpoint(base, first) {
        return None;
    }
    Some(first.clone())
}

fn server_from_info(domain: &str, info: &NodeInfo) -> Server {
    let name = info
        .metadata
        .node_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            info.software
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
        })
        .unwrap_or(domain)
        .chars()
        .take(255)
        .collect();
    Server {
        name,
        domain: domain.to_owned(),
        actor_id: None,
        handle: None,
    }
}

async fn document<T: DeserializeOwned>(client: &reqwest::Client, url: Url) -> Result<T, ApiError> {
    let mut response = client
        .get(url)
        .header(
            "Accept",
            "application/activity+json, application/jrd+json, application/json",
        )
        .send()
        .await
        .map_err(|_| unavailable())?;
    if !response.status().is_success() {
        return Err(not_found());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > MAX_DOCUMENT_BYTES - bytes.len() {
            return Err(not_found());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| not_found())
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 192 && b == 0 && matches!(c, 0 | 2))
                && !(a == 198 && matches!(b, 18 | 19))
                && !(a == 192 && b == 88 && c == 99)
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x200 || b == 0x0db8))
        }
    }
}

fn not_found() -> ApiError {
    ApiError::NotFound {
        error_message: "No ActivityPub server found for this domain".into(),
    }
}

fn unavailable() -> ApiError {
    ApiError::ServiceUnavailable {
        error_message: "Could not reach this domain".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_handles_and_rejects_ambiguous_targets() {
        assert_eq!(
            account_handle(" @alice@Example.ORG "),
            Some(("alice", "example.org".to_owned()))
        );
        assert_eq!(
            account_handle("peertube@video.example"),
            Some(("peertube", "video.example".to_owned()))
        );
        for invalid in [
            "example.org",
            "@@alice@example.org",
            "alice@localhost",
            "alice@127.0.0.1",
            "alice@example.org:443",
            "alice@other@example.org",
            "alice@example.org/path",
        ] {
            assert!(account_handle(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn mastodon_actor_uses_fixed_path_and_validates_the_document() {
        let base = domain_url("mastodon.social").unwrap();
        let info: NodeInfo = serde_json::from_value(json!({
            "software": {"name": "mastodon"},
            "metadata": {"nodeName": "Mastodon.social"},
            "protocols": ["activitypub"]
        }))
        .unwrap();
        let actor_url = instance_actor_url(&base, &info).unwrap();
        assert_eq!(actor_url.as_str(), "https://mastodon.social/actor");
        let actor: InstanceActor = serde_json::from_value(json!({
            "id": actor_url,
            "inbox": "https://mastodon.social/actor/inbox",
            "type": "Application"
        }))
        .unwrap();
        assert!(actor.matches(&actor_url));
        let other_inbox = InstanceActor {
            inbox: Url::parse("https://other.example/actor/inbox").unwrap(),
            ..actor
        };
        assert!(!other_inbox.matches(&actor_url));
    }

    #[test]
    fn uses_advertised_actor_and_rejects_non_application_types() {
        let base = domain_url("video.example").unwrap();
        let discovery: Discovery = serde_json::from_value(json!({"links": [
            {"rel": APPLICATION_REL, "href": "https://video.example/instance"}
        ]}))
        .unwrap();
        let url = advertised_instance_actor(&base, &discovery).unwrap();
        let mut info: NodeInfo = serde_json::from_value(json!({
            "software": {"name": "other"}, "metadata": {"nodeName": "someone"},
            "protocols": ["activitypub"]
        }))
        .unwrap();
        assert!(instance_actor_url(&base, &info).is_none());
        info.instance_actor = Some(url.clone());
        assert_eq!(instance_actor_url(&base, &info), Some(url.clone()));
        for kind in ["Person", "Service", "Group", "Application"] {
            let actor: InstanceActor = serde_json::from_value(json!({
                "id": url, "inbox": "https://video.example/inbox", "type": kind
            }))
            .unwrap();
            assert_eq!(actor.matches(&url), kind == "Application");
        }
        let foreign: Discovery = serde_json::from_value(json!({"links": [
            {"rel": APPLICATION_REL, "href": "https://other.example/instance"}
        ]}))
        .unwrap();
        assert!(advertised_instance_actor(&base, &foreign).is_none());
    }

    #[test]
    fn accepts_domains_without_url_components() {
        assert_eq!(
            domain_url(" Example.org. ").unwrap().host_str(),
            Some("example.org")
        );
        for input in [
            "localhost",
            "127.0.0.1",
            "example.org:443",
            "https://example.org",
            "example.org/path",
            "example.org@other.org",
            "example..org",
            "-example.org",
        ] {
            assert!(domain_url(input).is_none(), "{input}");
        }
    }

    #[test]
    fn rejects_non_public_dns_results() {
        for input in [
            "127.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "10.0.0.1",
            "::1",
            "::ffff:8.8.8.8",
            "fd00::1",
            "fe80::1",
            "2002::1",
        ] {
            assert!(!public_address(input.parse().unwrap()), "{input}");
        }
        assert!(public_address("8.8.8.8".parse().unwrap()));
        assert!(public_address("2606:4700::1111".parse().unwrap()));
    }
}

#[derive(Deserialize)]
struct WebFinger {
    subject: String,
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct InstanceActor {
    id: Url,
    inbox: Url,
    #[serde(rename = "type")]
    actor_type: ActorKind,
}

pub(super) async fn resolve_follow_target(base: &Url) -> Result<(Server, Url, Url), ApiError> {
    let domain = base.host_str().expect("validated domain");
    let client = public_client(domain).await?;
    let info = node_info(&client, base).await?;
    let actor = resolve_instance_actor(&client, base, &info).await?;
    Ok((server_from_info(domain, &info), actor.id, actor.inbox))
}

pub(crate) async fn verify_instance_sender(expected: &Url) -> Result<Url, ApiError> {
    let base = expected
        .domain()
        .and_then(domain_url)
        .filter(|base| same_origin_endpoint(base, expected))
        .ok_or_else(instance_follow_required)?;
    let (_, actor, inbox) = tokio::time::timeout(TIMEOUT, resolve_follow_target(&base))
        .await
        .map_err(|_| unavailable())?
        .map_err(|error| match error {
            ApiError::NotFound { .. } => instance_follow_required(),
            other => other,
        })?;
    if actor != *expected {
        return Err(instance_follow_required());
    }
    Ok(inbox)
}

pub(crate) fn instance_follow_required() -> ApiError {
    ApiError::Forbidden {
        error_message: "Follows require a verified instance Application actor".into(),
    }
}

async fn resolve_instance_actor(
    client: &reqwest::Client,
    base: &Url,
    info: &NodeInfo,
) -> Result<InstanceActor, ApiError> {
    let actor_url = match instance_actor_url(base, info) {
        Some(url) => url,
        None if software_is(info, "shig") => webfinger_actor_url(client, base, info).await?,
        None => return Err(missing_actor()),
    };
    let actor: InstanceActor = document(client, actor_url.clone()).await?;
    if !actor.matches(&actor_url) {
        return Err(missing_actor());
    }
    Ok(actor)
}

fn instance_actor_url(base: &Url, info: &NodeInfo) -> Option<Url> {
    if let Some(actor) = &info.instance_actor {
        return Some(actor.clone());
    }
    let path = if software_is(info, "mastodon") {
        "/actor"
    } else if software_is(info, "peertube") {
        "/accounts/peertube"
    } else {
        return None;
    };
    Some(base.join(path).expect("fixed path"))
}

fn software_is(info: &NodeInfo, software: &str) -> bool {
    info.software
        .name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(software))
}

impl InstanceActor {
    fn matches(&self, actor_url: &Url) -> bool {
        &self.id == actor_url
            && same_origin_endpoint(actor_url, &self.inbox)
            && matches!(self.actor_type, ActorKind::Application(_))
    }
}

fn same_origin_endpoint(base: &Url, url: &Url) -> bool {
    url.origin() == base.origin()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn missing_actor() -> ApiError {
    ApiError::NotFound {
        error_message: "This server did not advertise a compatible instance actor".into(),
    }
}

async fn webfinger_actor_url(
    client: &reqwest::Client,
    base: &Url,
    info: &NodeInfo,
) -> Result<Url, ApiError> {
    let domain = base.host_str().expect("validated domain");
    let account = info
        .metadata
        .node_name
        .as_deref()
        .map(str::trim)
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 255
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })
        .ok_or_else(missing_actor)?;
    let resource = format!("acct:{account}@{domain}");
    let mut url = base.join("/.well-known/webfinger").expect("fixed path");
    url.query_pairs_mut().append_pair("resource", &resource);
    let response: WebFinger = document(client, url).await?;
    if response.subject != resource {
        return Err(missing_actor());
    }
    response
        .links
        .into_iter()
        .find(|link| link.rel == "self" && same_origin_endpoint(base, &link.href))
        .map(|link| link.href)
        .ok_or_else(missing_actor)
}
