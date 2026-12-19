use crate::relay::state::RelayState;
use actix_web::{error::ErrorUnauthorized, get, web, HttpRequest, HttpResponse};

#[get("/announced")]
pub async fn get_root(
    state: web::Data<RelayState>,
    request: HttpRequest,
) -> actix_web::Result<HttpResponse> {
    announced(&state, &request).await
}

#[get("/announced/{prefix:.*}")]
pub async fn get_prefix(
    state: web::Data<RelayState>,
    request: HttpRequest,
) -> actix_web::Result<HttpResponse> {
    announced(&state, &request).await
}

async fn announced(state: &RelayState, request: &HttpRequest) -> actix_web::Result<HttpResponse> {
    let prefix = request.match_info().get("prefix").unwrap_or("");
    Ok(HttpResponse::Ok()
        .content_type("text/plain; charset=utf-8")
        .body(announced_prefix(state, request, prefix).await?))
}

pub(crate) async fn announced_prefix(
    state: &RelayState,
    request: &HttpRequest,
    prefix: &str,
) -> actix_web::Result<String> {
    let mut admission = state.auth.request(moq_auth::Transport::Http, prefix);
    admission.remote = request.peer_addr();
    if let Some(header) = request
        .headers()
        .get(actix_web::http::header::AUTHORIZATION)
    {
        let value = header
            .to_str()
            .map_err(|_| ErrorUnauthorized("invalid authorization header"))?;
        let (scheme, token) = value
            .split_once(' ')
            .ok_or_else(|| ErrorUnauthorized("invalid authorization header"))?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(ErrorUnauthorized("invalid authorization scheme"));
        }
        admission.token = Some(moq_auth::Token::new(
            moq_auth::Token::OUT_OF_BAND,
            token.trim().as_bytes().to_vec(),
        ));
    }
    if !request.query_string().is_empty() {
        admission.query = Some(request.query_string().to_string());
    }
    let lease = state
        .auth
        .admit(admission)
        .await
        .map_err(|_| ErrorUnauthorized("invalid token"))?;
    let Some(origin) = state.cluster.subscriber(lease.granted()) else {
        lease.close("unauthorized", Default::default());
        return Err(ErrorUnauthorized("unauthorized"));
    };
    let mut announcements = origin.consume().announced();
    let mut broadcasts = Vec::new();
    while let Some(update) = announcements.try_next() {
        if let moq_net::announce::Event::Present(update) = update {
            broadcasts.push(update.prefix.to_string());
        }
    }
    lease.close("done", Default::default());
    Ok(broadcasts.join("\n"))
}
