use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{TimeZone, Utc};
use serde_json::{Value, json};
use uc_core::{
    ErrorCategory, HttpClient, HttpError, HttpRequest, HttpResponse, MetricLine, ProviderRuntime,
    RefreshContext, fixed_clock,
};
use uc_providers::{
    LocalProvider, ProviderKind, credentials::CredentialStore, mapping::map_response,
};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 25, 12, 0, 0).unwrap()
}

fn response(status: u16, body: Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: HashMap::new(),
        body: serde_json::to_vec(&body).unwrap(),
    }
}

fn progress<'a>(lines: &'a [MetricLine], label: &str) -> &'a uc_core::ProgressLine {
    lines
        .iter()
        .find_map(|line| match line {
            MetricLine::Progress(line) if line.label == label => Some(line),
            _ => None,
        })
        .unwrap()
}

struct FakeHttp {
    response: HttpResponse,
    requests: Mutex<Vec<HttpRequest>>,
}

#[async_trait]
impl HttpClient for FakeHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.requests.lock().unwrap().push(request);
        Ok(self.response.clone())
    }
}

fn fake(status: u16, body: Value) -> Arc<FakeHttp> {
    Arc::new(FakeHttp {
        response: response(status, body),
        requests: Mutex::new(Vec::new()),
    })
}

fn setup(
    kind: ProviderKind,
    credentials: Value,
    http: Arc<dyn HttpClient>,
) -> (tempfile::TempDir, LocalProvider) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("credentials.json");
    std::fs::write(&path, serde_json::to_vec(&credentials).unwrap()).unwrap();
    let provider = LocalProvider::new(kind, CredentialStore::new(kind, path), http)
        .with_clock(fixed_clock(now()));
    (directory, provider)
}

enum ResetReply {
    Response(HttpResponse),
    Timeout,
    Transport,
    Pending,
}

struct ResetHttp {
    usage: HttpResponse,
    reset: ResetReply,
    requests: Mutex<Vec<HttpRequest>>,
}

#[async_trait]
impl HttpClient for ResetHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        assert_eq!(request.method, "GET");
        let url = request.url.clone();
        self.requests.lock().unwrap().push(request);
        match url.as_str() {
            "https://chatgpt.com/backend-api/wham/usage"
            | "https://api.anthropic.com/api/oauth/usage" => Ok(self.usage.clone()),
            "https://api.anthropic.com/api/oauth/profile" => Ok(response(
                200,
                json!({"organization":{"organization_type":"claude_pro"}}),
            )),
            "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits" => match &self.reset {
                ResetReply::Response(reply) => Ok(reply.clone()),
                ResetReply::Timeout => Err(HttpError::Timeout),
                ResetReply::Transport => {
                    Err(HttpError::Transport("private-transport-detail".into()))
                }
                ResetReply::Pending => std::future::pending().await,
            },
            _ => panic!("unexpected endpoint: {url}"),
        }
    }
}

fn reset_http(usage: HttpResponse, reset: ResetReply) -> Arc<ResetHttp> {
    Arc::new(ResetHttp {
        usage,
        reset,
        requests: Default::default(),
    })
}

fn reset_usage() -> HttpResponse {
    response(
        200,
        json!({
            "rate_limit":{"primary_window":{"used_percent":23}},
            "rate_limit_reset_credits":{"available_count":7}
        }),
    )
}

fn reset_credentials() -> Value {
    json!({"tokens":{"access_token":"fixture-token","account_id":"fixture-account"}})
}

fn reset_line(snapshot: &uc_core::ProviderSnapshot) -> &uc_core::ValuesLine {
    snapshot
        .lines
        .iter()
        .find_map(|line| match line {
            MetricLine::Values(line) if line.label == "Rate Limit Resets" => Some(line),
            _ => None,
        })
        .unwrap()
}

#[tokio::test]
async fn codex_reset_credit_expiries_enrich_count_using_available_credits_only() {
    let first = now() + chrono::Duration::days(1);
    let second = now() + chrono::Duration::days(2);
    let http = reset_http(
        reset_usage(),
        ResetReply::Response(response(
            200,
            json!({"credits":[
                {"status":"available","expires_at":first.to_rfc3339()},
                {"status":"used","expires_at":"not-a-date"},
                {"status":"available","expires_at":second.timestamp()}
            ]}),
        )),
    );
    let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http.clone());
    let snapshot = provider.refresh(RefreshContext::manual()).await;
    assert!(!snapshot.is_error());
    let line = reset_line(&snapshot);
    assert_eq!(
        line.values,
        vec![uc_core::MetricValue::count(7.0, "available")]
    );
    assert_eq!(line.expiries_at, vec![first, second]);
    assert_eq!(progress(&snapshot.lines, "Session").used, 23.0);
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].url,
        "https://chatgpt.com/backend-api/wham/usage"
    );
    assert_eq!(
        requests[1].url,
        "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits"
    );
    assert_eq!(requests[0].headers, requests[1].headers);
    for header in [
        ("Authorization", "Bearer fixture-token"),
        ("ChatGPT-Account-Id", "fixture-account"),
        ("Accept", "application/json"),
    ] {
        assert!(
            requests[1]
                .headers
                .contains(&(header.0.into(), header.1.into()))
        );
    }
    assert!(requests[1].timeout <= std::time::Duration::from_secs(3));
}

#[tokio::test]
async fn codex_reset_credit_failures_preserve_the_successful_usage_snapshot() {
    let mut cases: Vec<_> = [401, 429, 500]
        .into_iter()
        .map(|status| ResetReply::Response(response(status, json!({"error":"private-response"}))))
        .collect();
    cases.extend([
        ResetReply::Timeout,
        ResetReply::Transport,
        ResetReply::Response(HttpResponse {
            status: 200,
            headers: HashMap::new(),
            body: b"private-malformed-json".to_vec(),
        }),
    ]);
    for body in [
        json!(null),
        json!([]),
        json!({}),
        json!({"credits":"bad"}),
        json!({"credits":[{"status":"available","expires_at":true}]}),
        json!({"credits":[{"status":"available","expires_at":"2026-09-26T12:00:00Z"},{"status":"available","expires_at":"bad-date"}]}),
    ] {
        cases.push(ResetReply::Response(response(200, body)));
    }
    for reset in cases {
        let http = reset_http(reset_usage(), reset);
        let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http.clone());
        let snapshot = provider.refresh(RefreshContext::manual()).await;
        assert!(!snapshot.is_error());
        assert_eq!(reset_line(&snapshot).values[0].number, 7.0);
        assert!(reset_line(&snapshot).expiries_at.is_empty());
        assert_eq!(progress(&snapshot.lines, "Session").used, 23.0);
        assert_eq!(http.requests.lock().unwrap().len(), 2);
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("private-")
        );
    }
}

#[tokio::test]
async fn codex_reset_credit_request_is_bounded_when_transport_never_completes() {
    let http = reset_http(reset_usage(), ResetReply::Pending);
    let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http.clone());
    let snapshot = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        provider.refresh(RefreshContext::manual()),
    )
    .await
    .expect("optional request must not block usage indefinitely");
    assert!(!snapshot.is_error());
    assert_eq!(reset_line(&snapshot).values[0].number, 7.0);
    assert!(reset_line(&snapshot).expiries_at.is_empty());
    assert_eq!(http.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn reset_credit_lookup_is_skipped_without_successful_codex_count() {
    for (kind, usage) in [
        (ProviderKind::Codex, response(401, json!({}))),
        (ProviderKind::Codex, response(429, json!({}))),
        (ProviderKind::Codex, response(500, json!({}))),
        (
            ProviderKind::Codex,
            response(200, json!({"rate_limit":"invalid"})),
        ),
        (
            ProviderKind::Codex,
            response(
                200,
                json!({"rate_limit":{"primary_window":{"used_percent":1}}}),
            ),
        ),
        (
            ProviderKind::Claude,
            response(
                200,
                json!({"five_hour":{"utilization":1},"rate_limit_reset_credits":{"available_count":4}}),
            ),
        ),
    ] {
        let http = reset_http(usage, ResetReply::Pending);
        let credentials = if kind == ProviderKind::Codex {
            reset_credentials()
        } else {
            json!({"claudeAiOauth":{"accessToken":"fixture-token"}})
        };
        let (_directory, provider) = setup(kind, credentials, http.clone());
        provider.refresh(RefreshContext::manual()).await;
        let requests = http.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|request| !request.url.ends_with("rate-limit-reset-credits"))
        );
        assert_eq!(
            requests.len(),
            if kind == ProviderKind::Claude { 2 } else { 1 }
        );
    }
}

#[test]
fn claude_maps_real_units_and_preserves_null_vs_zero() {
    let response = response(
        200,
        json!({
            "five_hour": {"utilization": 0, "resets_at": null},
            "seven_day": {"utilization": 98, "resets_at": "2026-09-29T03:00:00Z"},
            "seven_day_sonnet": null,
            "limits": [{"kind":"weekly_scoped","scope":{"model":{"display_name":"Fable"}},"percent":12}],
            "extra_usage": {"is_enabled":true,"used_credits":1234,"monthly_limit":10000}
        }),
    );
    let mapped = map_response(ProviderKind::Claude, &response, now()).unwrap();
    assert_eq!(progress(&mapped.lines, "Session").used, 0.0);
    assert_eq!(progress(&mapped.lines, "Session").resets_at, None);
    assert_eq!(
        progress(&mapped.lines, "Weekly").period_duration_ms,
        Some(604_800_000)
    );
    assert_eq!(progress(&mapped.lines, "Fable").used, 12.0);
    assert!(!mapped.lines.iter().any(|line| line.label() == "Sonnet"));
    assert_eq!(progress(&mapped.lines, "Extra usage spent").used, 12.34);
    assert_eq!(progress(&mapped.lines, "Extra usage spent").limit, 100.0);
}

#[test]
fn codex_sole_weekly_primary_does_not_become_session() {
    let response = response(
        200,
        json!({
            "plan_type":"prolite",
            "rate_limit":{"primary_window":{"used_percent":84,"limit_window_seconds":604800,"reset_after_seconds":3600}},
            "additional_rate_limits":[null,{"limit_name":"GPT-Codex-Spark","rate_limit":{"primary_window":{"used_percent":3,"limit_window_seconds":18000}}}],
            "credits":{"balance":"14.9"},
            "rate_limit_reset_credits":{"available_count":0}
        }),
    );
    let mapped = map_response(ProviderKind::Codex, &response, now()).unwrap();
    assert_eq!(mapped.plan.as_deref(), Some("Pro 5x"));
    assert!(!mapped.lines.iter().any(|line| line.label() == "Session"));
    assert_eq!(
        progress(&mapped.lines, "Weekly").resets_at,
        Some(now() + chrono::Duration::hours(1))
    );
    assert_eq!(progress(&mapped.lines, "Spark").used, 3.0);
    let json = serde_json::to_value(&mapped.lines).unwrap();
    assert_eq!(json[2]["values"][0]["number"], 0.56);
    assert_eq!(json[2]["values"][1]["number"], 14.0);
    assert_eq!(json[3]["values"][0]["number"], 0.0);
}

#[test]
fn empty_usage_never_fabricates_a_limit() {
    for kind in [ProviderKind::Claude, ProviderKind::Codex] {
        let mapped = map_response(kind, &response(200, json!({})), now()).unwrap();
        assert_eq!(mapped.lines, vec![MetricLine::no_usage_data()]);
    }
}

#[test]
fn malformed_usage_is_a_decoding_error_without_response_body() {
    for (kind, body) in [
        (ProviderKind::Claude, json!([])),
        (
            ProviderKind::Claude,
            json!({"five_hour":{"utilization":true}}),
        ),
        (
            ProviderKind::Claude,
            json!({"five_hour":{"utilization":1,"resets_at":"private-malformed-data"}}),
        ),
        (
            ProviderKind::Codex,
            json!({"rate_limit":"private-malformed-data"}),
        ),
        (ProviderKind::Codex, json!({"credits":{"balance":"NaN"}})),
        (
            ProviderKind::Codex,
            json!({"rate_limit":{"primary_window":{"used_percent":-1}}}),
        ),
    ] {
        let error = map_response(kind, &response(200, body), now())
            .err()
            .unwrap();
        assert_eq!(error.category, ErrorCategory::Decoding);
        assert!(!error.message.contains("private-malformed-data"));
    }
}

#[test]
fn status_errors_are_classified_without_leaking_response() {
    for (status, category) in [
        (401, ErrorCategory::AuthExpired),
        (403, ErrorCategory::AuthInvalid),
        (429, ErrorCategory::RateLimited),
        (500, ErrorCategory::Http5xx),
        (404, ErrorCategory::Http4xx),
    ] {
        let error = map_response(
            ProviderKind::Codex,
            &response(status, json!({"error":"private-response"})),
            now(),
        )
        .err()
        .unwrap();
        assert_eq!(error.category, category);
        assert!(!error.message.contains("private-response"));
    }
}

#[tokio::test]
async fn claude_request_uses_oauth_beta_and_keeps_credentials_unchanged() {
    let http = fake(
        200,
        json!({"five_hour":{"utilization":4}, "organization":{"organization_type":"claude_max", "rate_limit_tier":"default_claude_max_5x"}}),
    );
    let (directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture-access","refreshToken":"fixture-refresh","expiresAt":2000000000000_i64,"subscriptionType":"max","rateLimitTier":"default_claude_max_5x"}}),
        http.clone(),
    );
    let path = directory.path().join("credentials.json");
    let original = std::fs::read(&path).unwrap();
    assert!(provider.has_local_credentials().await);
    let snapshot = provider.refresh(RefreshContext::manual()).await;
    assert!(!snapshot.is_error());
    assert_eq!(snapshot.plan.as_deref(), Some("Max 5x"));
    assert_eq!(std::fs::read(path).unwrap(), original);
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].url,
        "https://api.anthropic.com/api/oauth/profile"
    );
    assert_eq!(requests[1].url, "https://api.anthropic.com/api/oauth/usage");
    assert!(
        requests[0]
            .headers
            .contains(&("anthropic-beta".into(), "oauth-2025-04-20".into()))
    );
    assert!(
        requests[0]
            .headers
            .contains(&("Authorization".into(), "Bearer fixture-access".into()))
    );
    let serialized = serde_json::to_string(&snapshot).unwrap();
    assert!(!serialized.contains("fixture-access"));
    assert!(!serialized.contains("fixture-refresh"));
}

#[tokio::test]
async fn expired_and_scope_limited_logins_never_send_http() {
    for (credentials, category) in [
        (
            json!({"claudeAiOauth":{"accessToken":"fixture","expiresAt":1}}),
            ErrorCategory::AuthExpired,
        ),
        (
            json!({"claudeAiOauth":{"accessToken":"fixture","scopes":["user:inference"]}}),
            ErrorCategory::NotAvailable,
        ),
        (
            json!({"claudeAiOauth":{"accessToken":"bad\r\nheader"}}),
            ErrorCategory::AuthInvalid,
        ),
    ] {
        let http = fake(200, json!({}));
        let (_directory, provider) = setup(ProviderKind::Claude, credentials, http.clone());
        assert_eq!(
            provider
                .refresh(RefreshContext::scheduled())
                .await
                .error_category,
            Some(category)
        );
        assert!(http.requests.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn codex_account_header_and_auth_file_reload() {
    let http = fake(
        200,
        json!({"rate_limit":{"primary_window":{"used_percent":23}}}),
    );
    let (directory, provider) = setup(
        ProviderKind::Codex,
        json!({"tokens":{"access_token":"fixture-first","account_id":"fixture-account"}}),
        http.clone(),
    );
    provider.refresh(RefreshContext::manual()).await;
    std::fs::write(
        directory.path().join("credentials.json"),
        br#"{"tokens":{"access_token":"fixture-second","account_id":"fixture-next"}}"#,
    )
    .unwrap();
    provider.refresh(RefreshContext::manual()).await;
    let requests = http.requests.lock().unwrap();
    assert!(
        requests[0]
            .headers
            .contains(&("ChatGPT-Account-Id".into(), "fixture-account".into()))
    );
    assert!(
        requests[1]
            .headers
            .contains(&("Authorization".into(), "Bearer fixture-second".into()))
    );
    assert!(
        requests[1]
            .headers
            .contains(&("ChatGPT-Account-Id".into(), "fixture-next".into()))
    );
}

#[tokio::test]
async fn codex_expired_jwt_and_api_key_return_truthful_errors() {
    let jwt = format!(
        "header.{}.signature",
        URL_SAFE_NO_PAD.encode(br#"{"exp":1}"#)
    );
    for (credentials, category) in [
        (
            json!({"tokens":{"access_token":jwt}}),
            ErrorCategory::AuthExpired,
        ),
        (
            json!({"OPENAI_API_KEY":"fixture-api-key"}),
            ErrorCategory::NotAvailable,
        ),
    ] {
        let http = fake(200, json!({}));
        let (_directory, provider) = setup(ProviderKind::Codex, credentials, http.clone());
        assert_eq!(
            provider
                .refresh(RefreshContext::scheduled())
                .await
                .error_category,
            Some(category)
        );
        assert!(http.requests.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn rate_limit_honors_cooldown_even_for_manual_refresh() {
    let http = fake(429, json!({}));
    let (_directory, provider) = setup(
        ProviderKind::Codex,
        json!({"tokens":{"access_token":"fixture-token"}}),
        http.clone(),
    );
    assert_eq!(
        provider
            .refresh(RefreshContext::manual())
            .await
            .error_category,
        Some(ErrorCategory::RateLimited)
    );
    assert_eq!(
        provider
            .refresh(RefreshContext::manual())
            .await
            .error_category,
        Some(ErrorCategory::RateLimited)
    );
    assert_eq!(http.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn missing_unreadable_and_malformed_credentials_are_distinct() {
    let directory = tempfile::tempdir().unwrap();
    let missing = CredentialStore::new(ProviderKind::Codex, directory.path().join("missing.json"));
    assert_eq!(
        missing.load().await.err().unwrap().category,
        ErrorCategory::NotLoggedIn
    );
    let unreadable = CredentialStore::new(ProviderKind::Codex, directory.path());
    assert_eq!(
        unreadable.load().await.err().unwrap().category,
        ErrorCategory::CredentialAccess
    );
    let path = directory.path().join("invalid.json");
    std::fs::write(&path, b"malformed-private-content").unwrap();
    let invalid = CredentialStore::new(ProviderKind::Codex, path);
    let error = invalid.load().await.err().unwrap();
    assert_eq!(error.category, ErrorCategory::AuthInvalid);
    assert!(!error.message.contains("malformed-private-content"));
}

struct RedeemHttp {
    replies: Mutex<HashMap<String, HttpResponse>>,
    requests: Mutex<Vec<HttpRequest>>,
}

#[async_trait]
impl HttpClient for RedeemHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let reply = self.replies.lock().unwrap().get(&request.url).cloned();
        self.requests.lock().unwrap().push(request);
        reply.ok_or(HttpError::Transport("unexpected endpoint".into()))
    }
}

fn redeem_http(replies: &[(&str, HttpResponse)]) -> Arc<RedeemHttp> {
    Arc::new(RedeemHttp {
        replies: Mutex::new(
            replies
                .iter()
                .map(|(url, reply)| (url.to_string(), reply.clone()))
                .collect(),
        ),
        requests: Default::default(),
    })
}

const CREDITS_URL: &str = "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits";
const CONSUME_URL: &str = "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume";

#[tokio::test]
async fn codex_lists_spendable_reset_credits_soonest_first() {
    let later = now() + chrono::Duration::days(9);
    let sooner = now() + chrono::Duration::days(1);
    let http = redeem_http(&[(
        CREDITS_URL,
        response(
            200,
            json!({"credits":[
                {"id":"credit-later","status":"available","expires_at":later.to_rfc3339()},
                {"id":"credit-used","status":"used","expires_at":sooner.to_rfc3339()},
                {"id":"credit-sooner","status":"available","expires_at":sooner.timestamp()},
                {"id":"credit-open","status":"available","expires_at":null}
            ]}),
        ),
    )]);
    let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http.clone());
    let credits = provider.limit_reset_credits().await.unwrap();
    let ids: Vec<_> = credits.iter().map(|credit| credit.id.as_str()).collect();
    assert_eq!(ids, ["credit-sooner", "credit-later", "credit-open"]);
    assert_eq!(credits[0].expires_at, Some(sooner));
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert!(
        requests[0]
            .headers
            .contains(&("ChatGPT-Account-Id".into(), "fixture-account".into()))
    );
}

#[tokio::test]
async fn codex_spends_the_chosen_credit_with_its_request_id() {
    let http = redeem_http(&[(
        CONSUME_URL,
        response(
            200,
            json!({"code":"reset","credit":{"id":"credit-sooner","reset_type":"weekly"}}),
        ),
    )]);
    let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http.clone());
    let reply = provider
        .redeem_limit_reset("credit-sooner", "request-1")
        .await
        .unwrap();
    assert_eq!(reply.code, "reset");
    assert_eq!(reply.reset_type.as_deref(), Some("weekly"));
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    let body: Value = serde_json::from_slice(requests[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"credit_id":"credit-sooner","redeem_request_id":"request-1"})
    );
    for header in [
        ("Authorization", "Bearer fixture-token"),
        ("ChatGPT-Account-Id", "fixture-account"),
        ("Content-Type", "application/json"),
    ] {
        assert!(
            requests[0]
                .headers
                .contains(&(header.0.into(), header.1.into()))
        );
    }
}

#[tokio::test]
async fn codex_reports_refusals_and_failures_without_leaking_the_response() {
    let http = redeem_http(&[(
        CONSUME_URL,
        response(
            200,
            json!({"code":"nothing_to_reset","detail":"private-detail"}),
        ),
    )]);
    let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http);
    let reply = provider
        .redeem_limit_reset("credit", "request")
        .await
        .unwrap();
    assert_eq!(reply.code, "nothing_to_reset");
    assert_eq!(reply.reset_type, None);

    for (status, category) in [
        (403, ErrorCategory::AuthExpired),
        (429, ErrorCategory::RateLimited),
        (500, ErrorCategory::Http5xx),
    ] {
        let http = redeem_http(&[(
            CONSUME_URL,
            response(status, json!({"error":"private-body"})),
        )]);
        let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), http);
        let error = provider
            .redeem_limit_reset("credit", "request")
            .await
            .unwrap_err();
        assert_eq!(error.category, category);
        assert!(!error.message.contains("private-"));
    }

    let offline = redeem_http(&[]);
    let (_directory, provider) = setup(ProviderKind::Codex, reset_credentials(), offline);
    assert_eq!(
        provider
            .redeem_limit_reset("credit", "request")
            .await
            .unwrap_err()
            .category,
        ErrorCategory::Network
    );
}

#[tokio::test]
async fn claude_has_no_limit_resets_and_sends_nothing() {
    let http = redeem_http(&[]);
    let (_directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture-token"}}),
        http.clone(),
    );
    assert_eq!(
        provider.limit_reset_credits().await.unwrap_err().category,
        ErrorCategory::NotAvailable
    );
    assert_eq!(
        provider
            .redeem_limit_reset("credit", "request")
            .await
            .unwrap_err()
            .category,
        ErrorCategory::NotAvailable
    );
    assert!(http.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn codex_cards_carry_the_paid_through_date_their_login_states() {
    let claims = json!({"https://api.openai.com/auth":{
        "chatgpt_plan_type":"plus",
        "chatgpt_subscription_active_until":"2026-10-17T01:56:39+00:00",
        "chatgpt_subscription_last_checked":"2026-09-25T11:56:24+00:00"
    }});
    let id_token = format!(
        "header.{}.signature",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())
    );
    let http = fake(
        200,
        json!({"plan_type":"plus", "rate_limit":{"primary_window":{"used_percent":23}}}),
    );
    let (_directory, provider) = setup(
        ProviderKind::Codex,
        json!({"tokens":{"access_token":"fixture-token","account_id":"fixture-account","id_token":id_token}}),
        http.clone(),
    );
    let snapshot = provider.refresh(RefreshContext::manual()).await;
    assert!(!snapshot.is_error(), "{:?}", snapshot.error_category);
    assert_eq!(
        snapshot.plan_term,
        Some(uc_core::PlanTerm::Stated {
            ends_at: Utc.with_ymd_and_hms(2026, 10, 17, 1, 56, 39).unwrap(),
            checked_at: Some(Utc.with_ymd_and_hms(2026, 9, 25, 11, 56, 24).unwrap()),
        })
    );
    assert_eq!(http.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn claude_cards_from_a_credentials_file_refresh_the_profile_and_never_invent_a_term() {
    let http = fake(200, json!({"five_hour":{"utilization":15}}));
    let (_directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture-token"}}),
        http.clone(),
    );
    let snapshot = provider.refresh(RefreshContext::manual()).await;
    assert!(!snapshot.is_error(), "{:?}", snapshot.error_category);
    assert_eq!(snapshot.plan_term, None);
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].url,
        "https://api.anthropic.com/api/oauth/profile"
    );
    assert_eq!(requests[1].url, "https://api.anthropic.com/api/oauth/usage");
}

struct SubscriptionHttp {
    profiles: Mutex<std::collections::VecDeque<Value>>,
    profile_calls: std::sync::atomic::AtomicUsize,
    usage_calls: std::sync::atomic::AtomicUsize,
    usage_status: u16,
}

#[async_trait]
impl HttpClient for SubscriptionHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        if request.url.ends_with("/profile") {
            self.profile_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Ok(response(
                200,
                self.profiles.lock().unwrap().pop_front().unwrap(),
            ));
        }
        assert!(request.url.ends_with("/usage"));
        self.usage_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut reply = response(self.usage_status, json!({"five_hour":{"utilization":15}}));
        reply.headers.insert("retry-after".into(), "3600".into());
        Ok(reply)
    }
}

#[tokio::test]
async fn claude_profile_reads_pause_during_cooldown_and_resume_with_usage() {
    let client = Arc::new(SubscriptionHttp {
        profiles: Mutex::new([
            json!({"organization":{"organization_type":"claude_pro", "subscription_created_at":"2026-09-15T00:00:00Z"}}),
            json!({"organization":{"organization_type":"claude_free","subscription_status":"canceled","subscription_created_at":"2026-09-15T00:00:00Z"}}),
            json!({"organization":{"organization_type":"claude_pro","subscription_status":"active", "subscription_created_at":"2026-09-20T00:00:00Z"}}),
        ].into()),
        profile_calls: Default::default(),
        usage_calls: Default::default(),
        usage_status: 429,
    });
    let clock = Arc::new(Mutex::new(now()));
    let read_clock = clock.clone();
    let (directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture","subscriptionType":"pro"}}),
        client.clone(),
    );
    let provider = provider.with_clock(Arc::new(move || *read_clock.lock().unwrap()));
    for (offset, plan, started) in [
        (0, "Pro", Some("2026-09-15T00:00:00Z")),
        (60, "Free", None),
        (120, "Pro", Some("2026-09-20T00:00:00Z")),
    ] {
        let checked = now() + chrono::Duration::minutes(offset);
        *clock.lock().unwrap() = checked;
        let snapshot = provider.refresh(RefreshContext::scheduled()).await;
        assert_eq!(snapshot.error_category, Some(ErrorCategory::RateLimited));
        assert_eq!(snapshot.plan.as_deref(), Some(plan));
        assert_eq!(snapshot.plan_checked_at, Some(checked));
        assert_eq!(
            snapshot.plan_term,
            started.map(|started| uc_core::PlanTerm::MonthlyFrom {
                started_at: started.parse().unwrap(),
                checked_at: Some(checked),
            })
        );
        *clock.lock().unwrap() = checked + chrono::Duration::minutes(6);
        let during = provider.refresh(RefreshContext::scheduled()).await;
        assert_eq!(during.error_category, Some(ErrorCategory::RateLimited));
        assert_eq!(during.plan_checked_at, Some(checked));
    }
    assert_eq!(
        client
            .profile_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    assert_eq!(
        client.usage_calls.load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    std::fs::write(directory.path().join("credentials.json"), b"{}").unwrap();
    let invalid = provider.refresh(RefreshContext::manual()).await;
    assert_eq!(invalid.error_category, Some(ErrorCategory::AuthInvalid));
    assert_eq!(invalid.plan, None);
    assert_eq!(invalid.plan_checked_at, None);
    assert_eq!(invalid.plan_term, None);
}

#[tokio::test]
async fn claude_profiles_without_billing_state_only_a_marked_monthly_estimate() {
    let client = Arc::new(SubscriptionHttp {
        profiles: Mutex::new([
            json!({"organization":{"organization_type":"claude_max", "rate_limit_tier":"default_claude_max_5x", "subscription_created_at":"2026-07-31T00:00:00Z", "subscription_status":"active"}}),
            json!({"organization":{"organization_type":"claude_max", "rate_limit_tier":"default_claude_max_20x", "subscription_created_at":"2026-07-31T00:00:00Z", "subscription_status":"active", "cancel_at_period_end":true}}),
            json!({"organization":{"organization_type":"claude_max", "rate_limit_tier":"default_claude_max_20x"}}),
        ].into()),
        profile_calls: Default::default(),
        usage_calls: Default::default(),
        usage_status: 200,
    });
    let resubscribed_at = Utc.with_ymd_and_hms(2026, 10, 3, 7, 3, 48).unwrap();
    let clock = Arc::new(Mutex::new(resubscribed_at));
    let read_clock = clock.clone();
    let (_directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture","subscriptionType":"pro"}, "oauthAccount":{"subscriptionCreatedAt":"2026-07-05T00:00:00Z"}}),
        client.clone(),
    );
    let provider = provider.with_clock(Arc::new(move || *read_clock.lock().unwrap()));
    for (offset, confirmation_offset, plan, estimated) in [
        (0, 0, "Max 5x", true),
        (4, 0, "Max 5x", true),
        (5, 5, "Max 20x", true),
        (10, 10, "Max 20x", false),
    ] {
        *clock.lock().unwrap() = resubscribed_at + chrono::Duration::minutes(offset);
        let checked_at = resubscribed_at + chrono::Duration::minutes(confirmation_offset);
        let snapshot = provider.refresh(RefreshContext::scheduled()).await;
        assert_eq!(snapshot.error_category, None);
        assert_eq!(snapshot.plan.as_deref(), Some(plan));
        assert_eq!(snapshot.plan_checked_at, Some(checked_at));
        assert_eq!(
            snapshot.plan_term,
            estimated.then(|| uc_core::PlanTerm::MonthlyFrom {
                started_at: Utc.with_ymd_and_hms(2026, 7, 31, 0, 0, 0).unwrap(),
                checked_at: Some(checked_at),
            })
        );
        assert_eq!(progress(&snapshot.lines, "Session").used, 15.0);
    }
    assert_eq!(
        client
            .profile_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    assert_eq!(
        client.usage_calls.load(std::sync::atomic::Ordering::SeqCst),
        4
    );
}

#[tokio::test]
async fn claude_billing_is_read_independently_of_usage_and_removed_on_a_live_downgrade() {
    let org = "00000000-0000-4000-8000-000000000001";
    let client = Arc::new(SubscriptionHttp {
        profiles: Mutex::new([
            json!({"organization":{"uuid":org,"organization_type":"claude_max","rate_limit_tier":"default_claude_max_20x","subscription_created_at":"2026-07-31T00:00:00Z"}}),
            json!({"organization":{"uuid":org,"organization_type":"claude_free"}}),
        ].into()),
        profile_calls: Default::default(), usage_calls: Default::default(), usage_status: 429,
    });
    let clock = Arc::new(Mutex::new(now()));
    let read_clock = clock.clone();
    let (directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture","subscriptionType":"pro"}}),
        client,
    );
    let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
    let end = Utc.with_ymd_and_hms(2026, 11, 3, 7, 3, 48).unwrap();
    periods
        .save(
            org,
            "claude_max",
            Some("default_claude_max_20x"),
            &json!({"status":"active","next_charge_at":end.to_rfc3339()}),
            now(),
        )
        .unwrap();
    let provider = provider
        .with_billing_periods(periods.clone())
        .with_clock(Arc::new(move || *read_clock.lock().unwrap()));
    let first = provider.refresh(RefreshContext::manual()).await;
    assert_eq!(first.error_category, Some(ErrorCategory::RateLimited));
    assert_eq!(first.plan.as_deref(), Some("Max 20x"));
    assert_eq!(
        first.plan_term,
        Some(uc_core::PlanTerm::Stated {
            ends_at: end,
            checked_at: Some(now())
        })
    );
    let later = now() + chrono::Duration::minutes(1);
    *clock.lock().unwrap() = later;
    let next_end = Utc.with_ymd_and_hms(2026, 12, 3, 7, 3, 48).unwrap();
    periods
        .save(
            org,
            "claude_max",
            Some("default_claude_max_20x"),
            &json!({"status":"active","next_charge_at":next_end.to_rfc3339()}),
            later,
        )
        .unwrap();
    let renewed = provider.refresh(RefreshContext::scheduled()).await;
    assert_eq!(
        renewed.plan_term,
        Some(uc_core::PlanTerm::Stated {
            ends_at: next_end,
            checked_at: Some(later)
        })
    );
    *clock.lock().unwrap() = now() + chrono::Duration::minutes(60);
    let free = provider.refresh(RefreshContext::scheduled()).await;
    assert_eq!(free.plan.as_deref(), Some("Free"));
    assert_eq!(free.plan_term, None);
    assert_eq!(
        periods.get(org, Some("Max 20x"), *clock.lock().unwrap()),
        None
    );
}

#[tokio::test]
async fn claude_usage_rejection_requires_a_fresh_profile_but_preserves_confirmed_billing() {
    let org = "00000000-0000-4000-8000-000000000002";
    let usage = "https://api.anthropic.com/api/oauth/usage";
    let client = redeem_http(&[
        (
            "https://api.anthropic.com/api/oauth/profile",
            response(
                200,
                json!({"organization":{"uuid":org,"organization_type":"claude_pro","subscription_status":"active"}}),
            ),
        ),
        (usage, response(403, json!({}))),
    ]);
    let (directory, provider) = setup(
        ProviderKind::Claude,
        json!({"claudeAiOauth":{"accessToken":"fixture","subscriptionType":"pro"}}),
        client.clone(),
    );
    let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
    let end = now() + chrono::Duration::days(8);
    periods
        .save_from("claude", org, "Pro", Some(end), now(), "browser")
        .unwrap();
    let expected = Some(uc_core::PlanTerm::Stated {
        ends_at: end,
        checked_at: Some(now()),
    });
    let provider = provider.with_billing_periods(periods.clone());
    let rejected = provider.refresh(RefreshContext::scheduled()).await;
    assert_eq!(rejected.error_category, Some(ErrorCategory::AuthInvalid));
    assert_eq!(rejected.plan, None);
    assert_eq!(rejected.plan_checked_at, None);
    assert_eq!(rejected.plan_term, None);
    assert_eq!(periods.peek_for("claude", org, now()), expected);

    client.replies.lock().unwrap().insert(
        usage.into(),
        response(200, json!({"five_hour":{"utilization":15}})),
    );
    let later = now() + chrono::Duration::minutes(1);
    let recovered = provider
        .with_clock(fixed_clock(later))
        .refresh(RefreshContext::manual())
        .await;
    assert_eq!(recovered.error_category, None);
    assert_eq!(recovered.plan.as_deref(), Some("Pro"));
    assert_eq!(recovered.plan_checked_at, Some(later));
    assert_eq!(recovered.plan_term, expected);
}

struct CodexSubscriptionHttp {
    tokens: Value,
    token_status: u16,
    plan: &'static str,
    renewals: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl HttpClient for CodexSubscriptionHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        if request.url.ends_with("/oauth/token") {
            self.renewals
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Ok(response(self.token_status, self.tokens.clone()));
        }
        assert!(request.url.ends_with("/usage"));
        Ok(response(
            200,
            json!({"plan_type":self.plan, "rate_limit":{"primary_window":{"used_percent":23}}}),
        ))
    }
}

fn billing_codex_document(account: &str, plan: &str) -> Value {
    let claims = json!({"https://api.openai.com/auth":{
        "chatgpt_account_id":account,
        "chatgpt_user_id":"fixture-user",
        "chatgpt_plan_type":plan
    }});
    json!({"tokens":{
        "access_token":"fixture",
        "account_id":account,
        "id_token":format!("header.{}.signature", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()))
    }})
}

const BILLING_ACCOUNT: &str = "00000000-0000-4000-8000-000000000051";
const OTHER_ACCOUNT: &str = "00000000-0000-4000-8000-000000000052";

struct CodexBillingHttp {
    billing: Option<HttpResponse>,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl HttpClient for CodexBillingHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        assert_eq!(request.method, "GET");
        for header in [
            ("Authorization", "Bearer fixture"),
            ("ChatGPT-Account-Id", BILLING_ACCOUNT),
        ] {
            assert!(
                request
                    .headers
                    .contains(&(header.0.into(), header.1.into()))
            );
        }
        match request.url.as_str() {
            "https://chatgpt.com/backend-api/wham/usage" => Ok(response(
                200,
                json!({"account_id":BILLING_ACCOUNT,"plan_type":"prolite","rate_limit":{"primary_window":{"used_percent":23}}}),
            )),
            "https://chatgpt.com/backend-api/accounts/check/v4-2023-04-27" => {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.billing.clone().ok_or(HttpError::Timeout)
            }
            url => panic!("unexpected endpoint: {url}"),
        }
    }
}

fn codex_billing_setup(
    billing: Option<HttpResponse>,
) -> (
    tempfile::TempDir,
    LocalProvider,
    uc_providers::BillingPeriods,
    Arc<CodexBillingHttp>,
) {
    let client = Arc::new(CodexBillingHttp {
        billing,
        calls: Default::default(),
    });
    let (directory, provider) = setup(
        ProviderKind::Codex,
        billing_codex_document(BILLING_ACCOUNT, "prolite"),
        client.clone(),
    );
    let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
    (
        directory,
        provider.with_billing_periods(periods.clone()),
        periods,
        client,
    )
}

fn codex_entitlement(account: &str, renewal: chrono::DateTime<Utc>) -> Value {
    json!({
        "account":{"account_id":account,"plan_type":"prolite"},
        "entitlement":{
            "has_active_subscription":true,
            "cancels_at":null,
            "renews_at":renewal.to_rfc3339(),
            "expires_at":(renewal + chrono::Duration::hours(6)).to_rfc3339()
        }
    })
}

#[tokio::test]
async fn codex_checks_the_matching_paid_period_and_reuses_it_for_thirty_minutes() {
    let renewal = now() + chrono::Duration::days(10) + chrono::Duration::hours(8);
    let cancellation = renewal - chrono::Duration::days(1);
    for (cancel, renew, ends_at) in [
        (None, Some(renewal), renewal),
        (Some(cancellation), Some(renewal), cancellation),
        (None, None, renewal + chrono::Duration::hours(6)),
    ] {
        let mut row = codex_entitlement(BILLING_ACCOUNT, renewal);
        row["entitlement"]["cancels_at"] = json!(cancel);
        row["entitlement"]["renews_at"] = json!(renew);
        let other = codex_entitlement(OTHER_ACCOUNT, renewal + chrono::Duration::days(5));
        let (_directory, mut provider, periods, client) = codex_billing_setup(Some(response(
            200,
            json!({"accounts":{"default":other,(OTHER_ACCOUNT):other,(BILLING_ACCOUNT):row}}),
        )));
        for (minutes, checked, calls) in [(0, 0, 1), (29, 0, 1), (30, 30, 2)] {
            let current = now() + chrono::Duration::minutes(minutes);
            provider = provider.with_clock(fixed_clock(current));
            let snapshot = provider.refresh(RefreshContext::scheduled()).await;
            let expected = Some(uc_core::PlanTerm::Stated {
                ends_at,
                checked_at: Some(now() + chrono::Duration::minutes(checked)),
            });
            assert_eq!(snapshot.plan_term, expected);
            assert_eq!(
                periods.peek_for("codex", BILLING_ACCOUNT, current),
                expected
            );
            assert_eq!(periods.peek_for("codex", OTHER_ACCOUNT, current), None);
            assert_eq!(
                client.calls.load(std::sync::atomic::Ordering::SeqCst),
                calls
            );
        }
    }
}

#[tokio::test]
async fn codex_corrects_recent_legacy_expiry_and_keeps_the_renewal_after_a_login_refresh() {
    let renewal = now() + chrono::Duration::days(10);
    let expiry = renewal + chrono::Duration::hours(6);
    let row = codex_entitlement(BILLING_ACCOUNT, renewal);
    let (directory, provider, periods, client) = codex_billing_setup(Some(response(
        200,
        json!({"accounts":{(BILLING_ACCOUNT):row}}),
    )));
    periods
        .save_from(
            "codex",
            BILLING_ACCOUNT,
            "Pro 5x",
            Some(expiry),
            now() - chrono::Duration::minutes(1),
            "sync",
        )
        .unwrap();
    let first = provider.refresh(RefreshContext::scheduled()).await;
    assert_eq!(
        first.plan_term,
        Some(uc_core::PlanTerm::Stated {
            ends_at: renewal,
            checked_at: Some(now()),
        })
    );
    let later = now() + chrono::Duration::minutes(2);
    let mut document = billing_codex_document(BILLING_ACCOUNT, "prolite");
    let claims = json!({"https://api.openai.com/auth":{
        "chatgpt_account_id":BILLING_ACCOUNT,
        "chatgpt_plan_type":"prolite",
        "chatgpt_subscription_last_checked":later,
        "chatgpt_subscription_active_until":expiry,
    }});
    document["tokens"]["id_token"] = json!(format!(
        "header.{}.signature",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())
    ));
    std::fs::write(
        directory.path().join("credentials.json"),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();
    let second = provider
        .with_clock(fixed_clock(later))
        .refresh(RefreshContext::scheduled())
        .await;
    assert_eq!(second.plan_term, first.plan_term);
    assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn codex_never_attaches_a_period_to_another_workspaces_usage() {
    let client = fake(
        200,
        json!({"account_id":OTHER_ACCOUNT,"plan_type":"prolite",
        "rate_limit":{"primary_window":{"used_percent":23}}}),
    );
    let (directory, provider) = setup(
        ProviderKind::Codex,
        billing_codex_document(BILLING_ACCOUNT, "prolite"),
        client.clone(),
    );
    let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
    periods
        .save_from(
            "codex",
            BILLING_ACCOUNT,
            "Pro 5x",
            Some(now() + chrono::Duration::days(7)),
            now(),
            "browser",
        )
        .unwrap();
    let snapshot = provider
        .with_billing_periods(periods)
        .refresh(RefreshContext::scheduled())
        .await;
    assert_eq!(snapshot.plan_term, None);
    assert_eq!(client.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn codex_rejects_unverified_billing_without_losing_usage() {
    for (key, field, value) in [
        (OTHER_ACCOUNT, "/account/account_id", json!(OTHER_ACCOUNT)),
        (BILLING_ACCOUNT, "/account/account_id", json!(OTHER_ACCOUNT)),
        (BILLING_ACCOUNT, "/account/plan_type", json!("plus")),
        (
            BILLING_ACCOUNT,
            "/entitlement/has_active_subscription",
            json!(false),
        ),
        (BILLING_ACCOUNT, "/entitlement/renews_at", json!("invalid")),
        (BILLING_ACCOUNT, "/entitlement/renews_at", json!(now())),
    ] {
        let mut row = codex_entitlement(BILLING_ACCOUNT, now() + chrono::Duration::days(5));
        *row.pointer_mut(field).unwrap() = value;
        let (_directory, provider, periods, client) = codex_billing_setup(Some(response(
            200,
            json!({"accounts":{"default":row,(key):row}}),
        )));
        let snapshot = provider.refresh(RefreshContext::scheduled()).await;
        assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(snapshot.plan_term, None);
        assert_eq!(periods.peek_for("codex", BILLING_ACCOUNT, now()), None);
        assert_eq!(progress(&snapshot.lines, "Session").used, 23.0);
    }
}

#[tokio::test]
async fn codex_retries_unavailable_billing_without_losing_a_confirmed_period() {
    for billing in [None, Some(response(403, json!({})))] {
        let (_directory, mut provider, periods, client) = codex_billing_setup(billing);
        let checked = now() - chrono::Duration::days(1);
        let end = now() + chrono::Duration::days(7);
        periods
            .save_from(
                "codex",
                BILLING_ACCOUNT,
                "Pro 5x",
                Some(end),
                checked,
                "browser",
            )
            .unwrap();
        for (minutes, calls) in [(0, 1), (4, 1), (5, 2)] {
            provider = provider.with_clock(fixed_clock(now() + chrono::Duration::minutes(minutes)));
            let snapshot = provider.refresh(RefreshContext::scheduled()).await;
            assert_eq!(snapshot.error_category, None);
            assert_eq!(progress(&snapshot.lines, "Session").used, 23.0);
            assert_eq!(
                snapshot.plan_term,
                Some(uc_core::PlanTerm::Stated {
                    ends_at: end,
                    checked_at: Some(checked),
                })
            );
            assert_eq!(
                client.calls.load(std::sync::atomic::Ordering::SeqCst),
                calls
            );
        }
    }
}

#[tokio::test]
async fn codex_uses_the_live_period_when_the_previous_store_cannot_be_read() {
    let renewal = now() + chrono::Duration::days(7);
    let row = codex_entitlement(BILLING_ACCOUNT, renewal);
    for damaged in ["credentials", "revocations/credentials"] {
        let (directory, mut provider, periods, client) = codex_billing_setup(Some(response(
            200,
            json!({"accounts":{(BILLING_ACCOUNT):row}}),
        )));
        let earlier = now() - chrono::Duration::days(1);
        if damaged == "credentials" {
            periods
                .save_from(
                    "codex",
                    BILLING_ACCOUNT,
                    "Pro 5x",
                    Some(renewal),
                    earlier,
                    "browser",
                )
                .unwrap();
        } else {
            periods.invalidate_for("codex", BILLING_ACCOUNT).unwrap();
        }
        let entry = std::fs::read_dir(directory.path().join("billing").join(damaged))
            .unwrap()
            .flatten()
            .map(|file| file.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "bin"))
            .unwrap();
        std::fs::write(&entry, b"unreadable").unwrap();
        for minutes in [0, 10] {
            provider = provider.with_clock(fixed_clock(now() + chrono::Duration::minutes(minutes)));
            let snapshot = provider.refresh(RefreshContext::scheduled()).await;
            assert_eq!(
                snapshot.plan_term,
                Some(uc_core::PlanTerm::Stated {
                    ends_at: renewal,
                    checked_at: Some(now()),
                })
            );
        }
        assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(entry).unwrap(), b"unreadable");
    }
}

#[tokio::test]
async fn a_codex_billing_rate_limit_does_not_pause_quota_updates() {
    let mut limited = response(429, json!({}));
    limited.headers.insert("retry-after".into(), "1200".into());
    let (_directory, mut provider, _periods, client) = codex_billing_setup(Some(limited));
    for (minutes, calls) in [(0, 1), (10, 1), (20, 2)] {
        provider = provider.with_clock(fixed_clock(now() + chrono::Duration::minutes(minutes)));
        let snapshot = provider.refresh(RefreshContext::scheduled()).await;
        assert_eq!(snapshot.plan_term, None);
        assert_eq!(progress(&snapshot.lines, "Session").used, 23.0);
        assert_eq!(
            client.calls.load(std::sync::atomic::Ordering::SeqCst),
            calls
        );
    }
}

#[tokio::test]
async fn a_failed_codex_usage_read_cannot_revoke_billing_from_a_newer_plan() {
    for stale_plan in ["free", "plus"] {
        let (directory, provider) = setup(
            ProviderKind::Codex,
            billing_codex_document(BILLING_ACCOUNT, stale_plan),
            fake(429, json!({})),
        );
        let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
        let end = now() + chrono::Duration::days(7);
        periods
            .save_from(
                "codex",
                BILLING_ACCOUNT,
                "Pro 5x",
                Some(end),
                now(),
                "browser",
            )
            .unwrap();
        let snapshot = provider
            .with_billing_periods(periods.clone())
            .refresh(RefreshContext::scheduled())
            .await;
        assert_eq!(snapshot.error_category, Some(ErrorCategory::RateLimited));
        assert_eq!(
            periods.peek_for("codex", BILLING_ACCOUNT, now()),
            Some(uc_core::PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now()),
            })
        );
    }
}

#[tokio::test]
async fn codex_browser_billing_matches_the_current_account_and_live_plan() {
    let account = "00000000-0000-4000-8000-000000000021";
    let other = "00000000-0000-4000-8000-000000000022";
    for (status, live_plan, source_account, expected_term) in [
        (200, "prolite", account, true),
        (429, "prolite", account, true),
        (403, "prolite", account, false),
        (200, "free", account, false),
        (200, "prolite", other, false),
    ] {
        let (directory, provider) = setup(
            ProviderKind::Codex,
            billing_codex_document(account, "prolite"),
            fake(
                status,
                json!({"plan_type":live_plan,"rate_limit":{"primary_window":{"used_percent":23}}}),
            ),
        );
        let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
        let end = now() + chrono::Duration::days(30);
        periods
            .save_from(
                "codex",
                source_account,
                "Pro 5x",
                Some(end),
                now(),
                "browser",
            )
            .unwrap();
        let snapshot = provider
            .with_billing_periods(periods.clone())
            .refresh(RefreshContext::scheduled())
            .await;
        assert_eq!(
            snapshot.plan_term,
            expected_term.then_some(uc_core::PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now())
            })
        );
        if status == 429 {
            assert_eq!(snapshot.error_category, Some(ErrorCategory::RateLimited));
            assert_eq!(snapshot.plan_checked_at, Some(now()));
            assert_eq!(snapshot.plan.as_deref(), Some("Pro 5x"));
        }
        if live_plan == "free" {
            assert!(
                periods
                    .get_for("codex", account, Some("Pro 5x"), now())
                    .is_none()
            );
        }
    }
}

#[tokio::test]
async fn codex_cached_billing_keeps_its_original_confirmation_time_during_quota_failures() {
    let account = "00000000-0000-4000-8000-000000000031";
    let (directory, provider) = setup(
        ProviderKind::Codex,
        billing_codex_document(account, "plus"),
        fake(429, json!({})),
    );
    let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
    let end = now() + chrono::Duration::days(30);
    periods
        .save_from("codex", account, "Plus", Some(end), now(), "browser")
        .unwrap();
    let later = now() + chrono::Duration::minutes(15);
    let snapshot = provider
        .with_billing_periods(periods)
        .with_clock(fixed_clock(later))
        .refresh(RefreshContext::scheduled())
        .await;
    assert_eq!(snapshot.refreshed_at, later);
    assert_eq!(snapshot.plan_checked_at, Some(now()));
    assert_eq!(
        snapshot.plan_term,
        Some(uc_core::PlanTerm::Stated {
            ends_at: end,
            checked_at: Some(now())
        })
    );
}

#[tokio::test]
async fn a_fresh_signed_codex_period_survives_a_revoked_browser_source_during_quota_failure() {
    let account = "00000000-0000-4000-8000-000000000041";
    let end = now() + chrono::Duration::days(30);
    let claims = json!({"https://api.openai.com/auth":{
        "chatgpt_account_id":account,"chatgpt_plan_type":"plus",
        "chatgpt_subscription_last_checked":now().to_rfc3339(),
        "chatgpt_subscription_active_until":end.to_rfc3339()
    }});
    let mut document = billing_codex_document(account, "plus");
    document["tokens"]["id_token"] = Value::String(format!(
        "header.{}.signature",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())
    ));
    let (directory, provider) = setup(ProviderKind::Codex, document, fake(429, json!({})));
    let periods = uc_providers::BillingPeriods::new(directory.path().join("billing"));
    periods
        .save_from("codex", account, "Plus", Some(end), now(), "browser")
        .unwrap();
    periods
        .invalidate_source("codex", account, "browser")
        .unwrap();
    let snapshot = provider
        .with_billing_periods(periods)
        .refresh(RefreshContext::scheduled())
        .await;
    assert_eq!(snapshot.error_category, Some(ErrorCategory::RateLimited));
    assert_eq!(snapshot.plan.as_deref(), Some("Plus"));
    assert_eq!(snapshot.plan_checked_at, Some(now()));
    assert_eq!(
        snapshot.plan_term,
        Some(uc_core::PlanTerm::Stated {
            ends_at: end,
            checked_at: Some(now())
        })
    );
}

#[tokio::test]
async fn managed_codex_restarts_do_not_rotate_tokens_for_missing_or_stale_billing() {
    for (checked, end) in [
        (None, None),
        (
            Some(now() - chrono::Duration::days(20)),
            Some(now() - chrono::Duration::days(1)),
        ),
        (
            Some(now() - chrono::Duration::hours(2)),
            Some(now() + chrono::Duration::days(30)),
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(uc_accounts::AccountStore::new(
            directory.path().join("accounts"),
        ));
        let document = managed_codex_document(now() + chrono::Duration::days(1), checked, end);
        let record = store
            .import(
                "codex",
                "Managed",
                "account-one|user-one",
                &document,
                uc_accounts::CredentialMode::ManagedOauth,
            )
            .unwrap();
        let client = Arc::new(CodexSubscriptionHttp {
            tokens: json!({}),
            token_status: 503,
            plan: "plus",
            renewals: Default::default(),
        });
        for _ in 0..3 {
            let provider = LocalProvider::new(
                ProviderKind::Codex,
                CredentialStore::for_account(ProviderKind::Codex, store.clone(), record.clone()),
                client.clone(),
            )
            .with_clock(fixed_clock(now()));
            let snapshot = provider.refresh(RefreshContext::scheduled()).await;
            assert_eq!(snapshot.error_category, None);
            assert_eq!(snapshot.plan.as_deref(), Some("Plus"));
            assert_eq!(snapshot.plan_checked_at, Some(now()));
            assert_eq!(snapshot.plan_term, None);
        }
        assert_eq!(client.renewals.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(store.credentials(&record.id).unwrap(), document);
    }
}

fn managed_codex_document(
    expires: chrono::DateTime<Utc>,
    checked: Option<chrono::DateTime<Utc>>,
    ends: Option<chrono::DateTime<Utc>>,
) -> Value {
    let claims = json!({"https://api.openai.com/auth":{
        "chatgpt_account_id":"account-one",
        "chatgpt_user_id":"user-one",
        "chatgpt_plan_type":"plus",
        "chatgpt_subscription_last_checked":checked.map(|value| value.to_rfc3339()),
        "chatgpt_subscription_active_until":ends.map(|value| value.to_rfc3339())
    }});
    json!({
        "tokens":{
            "access_token":"fixture-old",
            "refresh_token":"fixture-refresh",
            "account_id":"account-one",
            "id_token":format!("header.{}.signature", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()))
        },
        "_usageControl":{"expiresAt":expires.timestamp_millis()}
    })
}

#[tokio::test]
async fn managed_codex_expiry_renews_once_when_billing_metadata_is_absent() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(uc_accounts::AccountStore::new(
        directory.path().join("accounts"),
    ));
    let document = managed_codex_document(now() - chrono::Duration::seconds(1), None, None);
    let record = store
        .import(
            "codex",
            "Managed",
            "account-one|user-one",
            &document,
            uc_accounts::CredentialMode::ManagedOauth,
        )
        .unwrap();
    let client = Arc::new(CodexSubscriptionHttp {
        tokens: json!({"access_token":"fixture-new", "refresh_token":"fixture-next", "expires_in":3600}),
        token_status: 200,
        plan: "plus",
        renewals: Default::default(),
    });
    for _ in 0..3 {
        let provider = LocalProvider::new(
            ProviderKind::Codex,
            CredentialStore::for_account(ProviderKind::Codex, store.clone(), record.clone()),
            client.clone(),
        )
        .with_clock(fixed_clock(now()));
        let snapshot = provider.refresh(RefreshContext::scheduled()).await;
        assert_eq!(snapshot.error_category, None);
        assert_eq!(snapshot.plan.as_deref(), Some("Plus"));
        assert_eq!(snapshot.plan_term, None);
    }
    assert_eq!(client.renewals.load(std::sync::atomic::Ordering::SeqCst), 1);
    let saved = store.credentials(&record.id).unwrap();
    assert_eq!(saved["tokens"]["access_token"], "fixture-new");
    assert_eq!(saved["tokens"]["refresh_token"], "fixture-next");
    assert_eq!(
        saved["_usageControl"]["expiresAt"],
        (now() + chrono::Duration::hours(1)).timestamp_millis()
    );
}

#[tokio::test]
async fn managed_codex_live_plan_change_does_not_rotate_valid_tokens() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(uc_accounts::AccountStore::new(
        directory.path().join("accounts"),
    ));
    let document = managed_codex_document(
        now() + chrono::Duration::days(1),
        Some(now()),
        Some(now() + chrono::Duration::days(30)),
    );
    let record = store
        .import(
            "codex",
            "Managed",
            "account-one|user-one",
            &document,
            uc_accounts::CredentialMode::ManagedOauth,
        )
        .unwrap();
    let client = Arc::new(CodexSubscriptionHttp {
        tokens: json!({}),
        token_status: 503,
        plan: "prolite",
        renewals: Default::default(),
    });
    let provider = LocalProvider::new(
        ProviderKind::Codex,
        CredentialStore::for_account(ProviderKind::Codex, store.clone(), record.clone()),
        client.clone(),
    )
    .with_clock(fixed_clock(now()));
    let snapshot = provider.refresh(RefreshContext::scheduled()).await;
    assert_eq!(snapshot.error_category, None);
    assert_eq!(snapshot.plan.as_deref(), Some("Pro 5x"));
    assert_eq!(snapshot.plan_checked_at, Some(now()));
    assert_eq!(snapshot.plan_term, None);
    assert_eq!(client.renewals.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(store.credentials(&record.id).unwrap(), document);
}
