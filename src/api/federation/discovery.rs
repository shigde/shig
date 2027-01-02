use crate::models::{error::ApiError, federation::context::FederationContext};
use activitypub_federation::{
    config::FederationConfig,
    fetch::webfinger::{build_webfinger_response, extract_webfinger_name, WEBFINGER_CONTENT_TYPE},
    protocol::context::WithContext,
    traits::Object,
    FEDERATION_CONTENT_TYPE,
};
use activitystreams_kinds::collection::{OrderedCollectionPageType, OrderedCollectionType};
use actix_web::{get, web, HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;

type Identity = web::Data<Option<FederationConfig<FederationContext>>>;

fn local(identity: &Identity) -> Result<&FederationConfig<FederationContext>, ApiError> {
    identity.get_ref().as_ref().ok_or_else(not_found)
}

fn not_found() -> ApiError {
    ApiError::NotFound {
        error_message: "Federation resource not found".into(),
    }
}

fn actor_for<'a>(
    identity: &'a Identity,
    name: &str,
) -> Result<&'a FederationConfig<FederationContext>, ApiError> {
    let instance = local(identity)?;
    if name != instance.local.preferred_username {
        return Err(not_found());
    }
    Ok(instance)
}

#[get("/federation/accounts/{name}")]
async fn actor(identity: Identity, name: web::Path<String>) -> Result<HttpResponse, ApiError> {
    let instance = actor_for(&identity, &name)?;
    let data = instance.to_request_data();
    let actor = data
        .app_data()
        .local
        .clone()
        .into_json(&data)
        .await
        .map_err(internal_error)?;
    Ok(HttpResponse::Ok()
        .content_type(FEDERATION_CONTENT_TYPE)
        .json(WithContext::new(
            actor,
            json!([
                "https://www.w3.org/ns/activitystreams",
                "https://w3id.org/security/v1"
            ]),
        )))
}

#[get("/.well-known/webfinger")]
async fn webfinger(identity: Identity, request: HttpRequest) -> Result<HttpResponse, ApiError> {
    let instance = local(&identity)?;
    let query =
        web::Query::<Vec<(String, String)>>::from_query(request.query_string()).map_err(|_| {
            ApiError::BadRequest {
                error_message: "Invalid WebFinger query".into(),
            }
        })?;
    let resources: Vec<_> = query.iter().filter(|(key, _)| key == "resource").collect();
    if resources.len() != 1 {
        return Err(ApiError::BadRequest {
            error_message: "Exactly one resource is required".into(),
        });
    }
    let resource = &resources[0].1;
    if resource != instance.local.id.as_str() {
        let name = extract_webfinger_name(resource, &instance.to_request_data())
            .map_err(|_| not_found())?;
        if name != instance.local.preferred_username {
            return Err(not_found());
        }
    }
    let relations: Vec<_> = query.iter().filter(|(key, _)| key == "rel").collect();
    let mut response =
        build_webfinger_response(instance.local.account(), instance.local.id.clone());
    response.aliases = vec![instance.local.id.clone()];
    // This URL serves JSON only, so do not advertise the helper's HTML profile link.
    response.links.retain(|link| {
        link.rel.as_deref() == Some("self")
            && (relations.is_empty()
                || relations
                    .iter()
                    .any(|(_, value)| Some(value.as_str()) == link.rel.as_deref()))
    });
    Ok(HttpResponse::Ok()
        .content_type(
            WEBFINGER_CONTENT_TYPE
                .to_str()
                .expect("static WebFinger media type"),
        )
        .insert_header(("Access-Control-Allow-Origin", "*"))
        .json(response))
}

#[get("/.well-known/nodeinfo")]
async fn nodeinfo_links(identity: Identity) -> Result<HttpResponse, ApiError> {
    let instance = local(&identity)?;
    Ok(HttpResponse::Ok().json(json!({"links": [{
        "rel": "http://nodeinfo.diaspora.software/ns/schema/2.0",
        "href": format!("{}/nodeinfo/2.0", instance.local.base_url)
    }, {
        "rel": crate::api::admin::federation::search::APPLICATION_REL,
        "href": instance.local.id
    }]})))
}

#[get("/nodeinfo/2.0")]
async fn nodeinfo(identity: Identity) -> Result<HttpResponse, ApiError> {
    let instance = local(&identity)?;
    Ok(HttpResponse::Ok().json(json!({
        "version": "2.0",
        "software": {"name": "shig", "version": env!("CARGO_PKG_VERSION")},
        "protocols": ["activitypub"],
        "services": {"inbound": [], "outbound": []},
        "openRegistrations": true,
        "usage": {"users": {}},
        "metadata": {"nodeName": instance.local.preferred_username, "federationStage": "follow-approval"}
    })))
}

fn internal_error(error: anyhow::Error) -> ApiError {
    log::error!("Could not serialize local ActivityPub identity: {error:#}");
    ApiError::InternalServerError {
        error_message: "Could not serialize federation resource".into(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmptyCollection {
    id: Url,
    #[serde(rename = "type")]
    kind: OrderedCollectionType,
    total_items: u64,
    ordered_items: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct CollectionQuery {
    #[serde(default)]
    offset: i64,
}

// Following is independent of incoming Follow approval; private responses are not public outbox items.
#[get("/federation/accounts/{name}/{collection:outbox|followers|following}")]
async fn collection(
    identity: Identity,
    path: web::Path<(String, String)>,
    query: web::Query<CollectionQuery>,
) -> Result<HttpResponse, ApiError> {
    let (name, kind) = path.into_inner();
    let instance = actor_for(&identity, &name)?;
    if query.offset < 0 {
        return Err(ApiError::BadRequest {
            error_message: "Invalid collection offset".into(),
        });
    }
    if kind == "followers" {
        let data = instance.to_request_data();
        let pool = data.pool.clone();
        let actor_id = data.local.actor_id;
        let offset = query.offset;
        let (items, total) = web::block(move || {
            let mut conn = pool.get()?;
            crate::db::federation::inbox::follow::read::accepted_followers(
                &mut conn, actor_id, offset,
            )
        })
        .await
        .map_err(|_| ApiError::InternalServerError {
            error_message: "Follower lookup failed".into(),
        })??;
        let base = &instance.local.followers;
        let mut collection = json!({
            "id": if offset == 0 { base.to_string() } else { format!("{base}?offset={offset}") },
            "type": if offset == 0 { json!(OrderedCollectionType::default()) } else { json!(OrderedCollectionPageType::default()) },
            "totalItems": total,
            "orderedItems": items,
        });
        if offset > 0 {
            collection["partOf"] = json!(base);
        }
        if offset.saturating_add(50) < total {
            collection["next"] = json!(format!("{base}?offset={}", offset + 50));
        }
        return Ok(HttpResponse::Ok()
            .content_type(FEDERATION_CONTENT_TYPE)
            .json(WithContext::new_default(collection)));
    }
    let id = match kind.as_str() {
        "outbox" => &instance.local.outbox,
        "followers" => &instance.local.followers,
        _ => &instance.local.following,
    };
    Ok(HttpResponse::Ok()
        .content_type(FEDERATION_CONTENT_TYPE)
        .json(WithContext::new_default(EmptyCollection {
            id: id.clone(),
            kind: OrderedCollectionType::default(),
            total_items: 0,
            ordered_items: vec![],
        })))
}

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(actor)
        .service(webfinger)
        .service(nodeinfo_links)
        .service(nodeinfo)
        .service(collection);
}

#[cfg(test)]
mod tests;
