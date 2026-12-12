use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, Months, NaiveDate, NaiveDateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uc_accounts::{AccountError, KeyStore};
use uc_core::{ErrorCategory, HttpRequest, PlanTerm, SharedHttpClient, SimpleProviderError};

use crate::ProviderKind;
use crate::credentials::jwt_claims;

const PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const PROFILE_TIMEOUT: Duration = Duration::from_secs(5);
const PROFILE_RECHECK: chrono::Duration = chrono::Duration::minutes(5);
const PROFILE_RETRY: chrono::Duration = chrono::Duration::minutes(1);
pub(crate) const TERM_RECHECK: chrono::Duration = chrono::Duration::hours(1);
const CODEX_RECHECK: chrono::Duration = chrono::Duration::minutes(30);
const CODEX_RETRY: chrono::Duration = chrono::Duration::minutes(5);
const CODEX_TIMEOUT: Duration = Duration::from_secs(4);
const CODEX_BILLING_URL: &str = "https://chatgpt.com/backend-api/accounts/check/v4-2023-04-27";

#[derive(Default)]
pub(crate) struct CodexBilling {
    last: tokio::sync::Mutex<Option<CodexCheck>>,
}

struct CodexCheck {
    account: String,
    plan: String,
    retry_at: DateTime<Utc>,
    unsaved: Option<PlanTerm>,
    inactive_at: Option<DateTime<Utc>>,
}

enum CodexPeriod {
    Active(DateTime<Utc>),
    Inactive,
}

fn codex_period(
    data: &Value,
    account: &str,
    plan: &str,
    now: DateTime<Utc>,
) -> Option<CodexPeriod> {
    let accounts = data["accounts"]
        .as_object()
        .filter(|rows| rows.len() <= 33)?;
    let row = accounts.get(account)?;
    let identity = &row["account"];
    if !identity["account_id"].is_null()
        && organization_uuid_value(identity["account_id"].as_str()?)? != account
    {
        return None;
    }
    let reported = crate::mapping::codex_plan(identity["plan_type"].as_str()?)?;
    let details = &row["entitlement"];
    if !details["has_active_subscription"].as_bool()? || reported == "Free" {
        return Some(CodexPeriod::Inactive);
    }
    if reported != plan {
        return None;
    }
    let end = BillingPeriods::codex_period_end(details)?;
    Some(if end > now {
        CodexPeriod::Active(end)
    } else {
        CodexPeriod::Inactive
    })
}

async fn request_codex_period(
    http: &SharedHttpClient,
    token: &str,
    account: &str,
    plan: &str,
    now: DateTime<Utc>,
) -> Result<CodexPeriod, chrono::Duration> {
    let request = HttpRequest::get(CODEX_BILLING_URL)
        .bearer(token)
        .header("ChatGPT-Account-Id", account)
        .header("Accept", "application/json")
        .max_response_bytes(2 * 1024 * 1024)
        .timeout(CODEX_TIMEOUT);
    let response = tokio::time::timeout(CODEX_TIMEOUT, http.send(request))
        .await
        .map_err(|_| CODEX_RETRY)?
        .map_err(|_| CODEX_RETRY)?;
    if !response.is_success() {
        let seconds = response
            .header("retry-after")
            .and_then(|raw| raw.parse::<i64>().ok())
            .unwrap_or_default()
            .clamp(CODEX_RETRY.num_seconds(), 86400);
        return Err(chrono::Duration::seconds(seconds));
    }
    let data = response.json().map_err(|_| CODEX_RETRY)?;
    codex_period(&data, account, plan, now).ok_or(CODEX_RETRY)
}

impl CodexBilling {
    pub(crate) async fn term(
        &self,
        periods: BillingPeriods,
        credentials: &crate::credentials::Credentials,
        plan: &str,
        now: DateTime<Utc>,
        live: Option<&SharedHttpClient>,
        signed: Option<PlanTerm>,
    ) -> Option<PlanTerm> {
        let Some(account) = credentials.billing_account_id.as_deref() else {
            return signed;
        };
        let mut last = self.last.lock().await;
        let (store, id, tier) = (periods.clone(), account.to_owned(), plan.to_owned());
        let (cached, verified) =
            uc_core::load_blocking(move || store.cached_codex_term(&id, &tier, now)).await;
        if last
            .as_ref()
            .is_some_and(|entry| entry.account != account || entry.plan != plan)
        {
            if live.is_none() {
                return cached.or(signed);
            }
            *last = None;
        }
        let entry = last.get_or_insert_with(|| CodexCheck {
            account: account.into(),
            plan: plan.into(),
            retry_at: now,
            unsaved: None,
            inactive_at: None,
        });
        let unsaved = entry.unsaved.clone().filter(|term| {
            matches!(term, PlanTerm::Stated {ends_at, checked_at: Some(at)} if *ends_at > now && *at <= now)
        });
        let recent = verified
            || matches!(&unsaved, Some(PlanTerm::Stated {checked_at: Some(at), ..}) if now - *at < CODEX_RECHECK);
        let missing = cached.is_none();
        let stored = crate::newest_confirmed_term(cached, unsaved);
        let fallback = stored.or(signed).filter(|term| match term {
            PlanTerm::Stated {
                checked_at: Some(at),
                ..
            } => entry.inactive_at.is_none_or(|removed| *at > removed),
            _ => false,
        });
        let Some(http) = live else {
            return fallback;
        };
        if !paid_plan_for("codex", plan) {
            if plan.eq_ignore_ascii_case("free") {
                let id = account.to_owned();
                let _ =
                    uc_core::load_blocking(move || periods.invalidate_for_at("codex", &id, now))
                        .await;
            }
            return None;
        }
        if recent || now < entry.retry_at {
            return fallback;
        }
        let (id, tier) = (account.to_owned(), plan.to_owned());
        match request_codex_period(http, &credentials.access_token, account, plan, now).await {
            Ok(CodexPeriod::Active(end)) => {
                let term = PlanTerm::Stated {
                    ends_at: end,
                    checked_at: Some(now),
                };
                let saved = uc_core::load_blocking(move || {
                    periods.save_from("codex", &id, &tier, Some(end), now, "codex-oauth")
                })
                .await;
                entry.unsaved = saved.is_err().then(|| term.clone());
                entry.inactive_at = None;
                Some(term)
            }
            Ok(CodexPeriod::Inactive) => {
                entry.unsaved = None;
                entry.inactive_at = Some(now);
                entry.retry_at = now + CODEX_RETRY;
                let _ =
                    uc_core::load_blocking(move || periods.invalidate_for_at("codex", &id, now))
                        .await;
                None
            }
            Err(retry) => {
                entry.retry_at = now + retry;
                if missing {
                    let _ = uc_core::load_blocking(move || {
                        periods.get_for("codex", &id, Some(&tier), now)
                    })
                    .await;
                }
                fallback
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct BillingPeriods {
    store: KeyStore,
    revocations: KeyStore,
}

impl BillingPeriods {
    pub fn codex_period_end(details: &Value) -> Option<DateTime<Utc>> {
        ["cancels_at", "renews_at", "expires_at"]
            .into_iter()
            .map(|field| &details[field])
            .find(|value| !value.is_null())
            .and_then(billing_timestamp)
    }

    pub fn plan(raw: &str, tier: Option<&str>) -> Option<String> {
        paid_plan(raw, tier)
    }

    pub fn plan_for(provider: &str, raw: &str, tier: Option<&str>) -> Option<String> {
        match provider {
            "claude" => paid_plan(raw, tier),
            "codex" => crate::mapping::codex_plan(raw).filter(|plan| paid_plan_for(provider, plan)),
            _ => None,
        }
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            revocations: KeyStore::new(root.join("revocations")),
            store: KeyStore::new(root),
        }
    }

    pub fn default_store() -> Self {
        Self::new(
            uc_core::paths::config_dir()
                .join("accounts")
                .join("billing-periods"),
        )
    }

    pub fn enable_browser(&self, organizations: &[String]) -> Result<(), SimpleProviderError> {
        self.enable_browser_for("claude", organizations)
    }

    pub fn enable_browser_for(
        &self,
        provider: &str,
        accounts: &[String],
    ) -> Result<(), SimpleProviderError> {
        if !matches!(provider, "claude" | "codex")
            || accounts.len() > 32
            || accounts
                .iter()
                .any(|org| organization_uuid_value(org).is_none())
        {
            return Err(billing_error(ErrorCategory::Decoding));
        }
        self.store
            .add_login(
                &billing_id_for(provider, "browser-connection"),
                provider,
                "Billing browser",
                "billing",
                &json!({"schemaVersion":1,"browserEnabled":true,"organizations":accounts}),
            )
            .map(|_| ())
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))
    }

    pub fn browser_enabled(&self) -> bool {
        self.browser_enabled_for("claude")
    }

    pub fn browser_enabled_for(&self, provider: &str) -> bool {
        self.store
            .secret(&billing_id_for(provider, "browser-connection"))
            .ok()
            .is_some_and(|document| {
                document["schemaVersion"] == 1 && document["browserEnabled"] == true
            })
    }

    pub fn browser_organizations(&self) -> Vec<String> {
        self.browser_accounts("claude")
    }

    pub fn browser_accounts(&self, provider: &str) -> Vec<String> {
        self.store
            .secret(&billing_id_for(provider, "browser-connection"))
            .ok()
            .and_then(|document| document["organizations"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|value| organization_uuid_value(value.as_str()?))
            .collect()
    }

    pub fn save(
        &self,
        organization_uuid: &str,
        raw_plan_type: &str,
        tier: Option<&str>,
        billing_json: &Value,
        observed_at: DateTime<Utc>,
    ) -> Result<(), SimpleProviderError> {
        let organization_uuid = organization_uuid_value(organization_uuid)
            .ok_or_else(|| billing_error(ErrorCategory::Decoding))?;
        let plan = paid_plan(raw_plan_type, tier);
        let ends_at = billing_json["status"]
            .as_str()
            .is_some_and(|status| status.trim().eq_ignore_ascii_case("active"))
            .then(|| {
                if billing_json["plan_ending_at"].is_null() {
                    billing_timestamp(&billing_json["next_charge_at"])
                } else {
                    billing_timestamp(&billing_json["plan_ending_at"])
                }
            })
            .flatten()
            .filter(|ends_at| *ends_at > observed_at);
        let (Some(plan), Some(ends_at)) = (plan, ends_at) else {
            return self.invalidate_for_at("claude", &organization_uuid, observed_at);
        };
        let id = billing_id(&organization_uuid);
        let _lock = self
            .store
            .renewal_lock(&id)
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?;
        if self
            .revoked_at("claude", &organization_uuid)?
            .is_some_and(|at| at >= observed_at)
        {
            return Ok(());
        }
        self.store
            .add_login(
                &id,
                "claude",
                "Claude billing",
                "billing",
                &json!({
                    "schemaVersion": 1,
                    "organizationUuid": organization_uuid,
                    "plan": plan,
                    "endsAt": ends_at.to_rfc3339(),
                    "observedAt": observed_at.to_rfc3339(),
                }),
            )
            .map(|_| ())
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))
    }

    pub fn invalidate(&self, organization_uuid: &str) -> Result<(), SimpleProviderError> {
        self.invalidate_for("claude", organization_uuid)
    }

    pub fn invalidate_for(
        &self,
        provider: &str,
        account_uuid: &str,
    ) -> Result<(), SimpleProviderError> {
        self.invalidate_for_at(provider, account_uuid, Utc::now())
    }

    pub(crate) fn invalidate_for_at(
        &self,
        provider: &str,
        account_uuid: &str,
        observed_at: DateTime<Utc>,
    ) -> Result<(), SimpleProviderError> {
        if !matches!(provider, "claude" | "codex") {
            return Err(billing_error(ErrorCategory::Decoding));
        }
        let organization_uuid = organization_uuid_value(account_uuid)
            .ok_or_else(|| billing_error(ErrorCategory::Decoding))?;
        let id = billing_id_for(provider, &organization_uuid);
        let _lock = self
            .store
            .renewal_lock(&id)
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?;
        let confirmations = self.confirmations(provider, &organization_uuid)?;
        if confirmations
            .values()
            .any(|value| billing_timestamp(&value["observedAt"]).is_some_and(|at| at > observed_at))
        {
            return Ok(());
        }
        self.record_revocation(provider, &organization_uuid, observed_at)?;
        self.remove(&id)
    }

    fn remove(&self, id: &str) -> Result<(), SimpleProviderError> {
        match self.store.remove(id) {
            Ok(()) | Err(AccountError::NotFound) => Ok(()),
            Err(_) => Err(billing_error(ErrorCategory::CredentialAccess)),
        }
    }

    pub fn get(
        &self,
        organization_uuid: &str,
        fresh_profile_plan: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<PlanTerm> {
        self.get_for("claude", organization_uuid, fresh_profile_plan, now)
    }

    pub fn get_for(
        &self,
        provider: &str,
        account_uuid: &str,
        fresh_profile_plan: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<PlanTerm> {
        let account_uuid = organization_uuid_value(account_uuid)?;
        let plan = fresh_profile_plan?;
        if plan.trim().eq_ignore_ascii_case("free") {
            let _ = self.invalidate_for_at(provider, &account_uuid, now);
            return None;
        }
        if !paid_plan_for(provider, plan) {
            return None;
        }
        let id = billing_id_for(provider, &account_uuid);
        let _lock = self.store.renewal_lock(&id).ok()?;
        let confirmations = self.confirmations(provider, &account_uuid).ok()?;
        if !confirmations.is_empty()
            && confirmations.values().all(|evidence| {
                evidence["plan"].as_str() != Some(plan)
                    && billing_timestamp(&evidence["observedAt"]).is_some_and(|at| at <= now)
            })
        {
            let _ = self.record_revocation(provider, &account_uuid, now);
            let _ = self.remove(&id);
        }
        latest_billing_term(
            confirmations
                .values()
                .filter(|evidence| evidence["plan"].as_str() == Some(plan)),
            now,
        )
    }

    pub(crate) fn cached_codex_term(
        &self,
        account: &str,
        plan: &str,
        now: DateTime<Utc>,
    ) -> (Option<PlanTerm>, bool) {
        let Ok(confirmations) = self.confirmations("codex", account) else {
            return (None, false);
        };
        let term = latest_billing_term(
            confirmations.values().filter(|entry| entry["plan"] == plan),
            now,
        );
        let verified = confirmations.get("codex-oauth").is_some_and(|entry| {
            entry["plan"] == plan
                && matches!(evidence_term(entry, now), Some(PlanTerm::Stated { checked_at: Some(at), .. }) if now - at < CODEX_RECHECK)
        });
        (term, verified)
    }

    pub fn peek_for(
        &self,
        provider: &str,
        account_uuid: &str,
        now: DateTime<Utc>,
    ) -> Option<PlanTerm> {
        let account_uuid = organization_uuid_value(account_uuid)?;
        latest_billing_term(
            self.confirmations(provider, &account_uuid).ok()?.values(),
            now,
        )
    }

    pub fn save_from(
        &self,
        provider: &str,
        account_uuid: &str,
        plan: &str,
        ends_at: Option<DateTime<Utc>>,
        observed_at: DateTime<Utc>,
        source: &str,
    ) -> Result<(), SimpleProviderError> {
        if !matches!(provider, "claude" | "codex") || source.is_empty() || source.len() > 128 {
            return Err(billing_error(ErrorCategory::Decoding));
        }
        let account_uuid = organization_uuid_value(account_uuid)
            .ok_or_else(|| billing_error(ErrorCategory::Decoding))?;
        let id = billing_id_for(provider, &account_uuid);
        let _lock = self
            .store
            .renewal_lock(&id)
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?;
        let mut confirmations = self.confirmations(provider, &account_uuid)?;
        if self
            .revoked_at(provider, &account_uuid)?
            .is_some_and(|at| at >= observed_at)
        {
            return Ok(());
        }
        supersede_billing_conflicts(&mut confirmations, observed_at);
        if confirmations
            .get(source)
            .and_then(|evidence| billing_timestamp(&evidence["observedAt"]))
            .is_some_and(|checked| checked > observed_at)
        {
            return Ok(());
        }
        if let Some(ends_at) =
            ends_at.filter(|end| *end > observed_at && paid_plan_for(provider, plan))
        {
            let agrees = |evidence: &Value| {
                evidence["plan"].as_str() == Some(plan)
                    && billing_timestamp(&evidence["endsAt"]) == Some(ends_at)
            };
            if confirmations.values().any(|evidence| {
                !agrees(evidence)
                    && billing_timestamp(&evidence["observedAt"])
                        .is_some_and(|checked| checked >= observed_at)
            }) {
                return Ok(());
            }
            confirmations.retain(|_, evidence| agrees(evidence));
            confirmations.insert(source.into(), json!({"plan":plan,"endsAt":ends_at.to_rfc3339(),"observedAt":observed_at.to_rfc3339()}));
        } else {
            confirmations.remove(source);
            confirmations.remove("legacy");
        }
        confirmations.retain(|_, evidence| {
            billing_timestamp(&evidence["observedAt"]).is_some()
                && billing_timestamp(&evidence["endsAt"]).is_some_and(|end| end > observed_at)
        });
        self.write_confirmations(provider, &account_uuid, confirmations)
    }

    fn revoked_at(
        &self,
        provider: &str,
        account_uuid: &str,
    ) -> Result<Option<DateTime<Utc>>, SimpleProviderError> {
        match self
            .revocations
            .secret(&billing_id_for(provider, account_uuid))
        {
            Ok(value) if value["provider"] == provider && value["accountUuid"] == account_uuid => {
                billing_timestamp(&value["observedAt"])
                    .map(Some)
                    .ok_or_else(|| billing_error(ErrorCategory::Decoding))
            }
            Err(AccountError::NotFound) => Ok(None),
            _ => Err(billing_error(ErrorCategory::CredentialAccess)),
        }
    }

    fn record_revocation(
        &self,
        provider: &str,
        account_uuid: &str,
        observed_at: DateTime<Utc>,
    ) -> Result<(), SimpleProviderError> {
        if self
            .revoked_at(provider, account_uuid)?
            .is_some_and(|at| at >= observed_at)
        {
            return Ok(());
        }
        self.revocations.add_login(&billing_id_for(provider, account_uuid), provider, "Billing revocation", "billing", &json!({
            "schemaVersion": 1, "provider": provider, "accountUuid": account_uuid, "observedAt": observed_at.to_rfc3339()
        })).map(|_| ()).map_err(|_| billing_error(ErrorCategory::CredentialAccess))
    }

    pub(crate) fn sync_evidence(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<crate::device_sync::BillingEvidence>, SimpleProviderError> {
        use crate::device_sync::BillingEvidence;
        let mut output = std::collections::BTreeMap::new();
        for entry in self
            .store
            .list()
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?
        {
            let value = self
                .store
                .secret(&entry.id)
                .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?;
            let raw = value["accountUuid"]
                .as_str()
                .or_else(|| value["organizationUuid"].as_str());
            let Some(account_uuid) = raw.and_then(organization_uuid_value) else {
                continue;
            };
            if entry.id != billing_id_for(&entry.service, &account_uuid) {
                continue;
            }
            let confirmations = self.confirmations(&entry.service, &account_uuid)?;
            if let Some((observed_at, evidence)) = confirmations
                .values()
                .filter_map(|value| {
                    let at = billing_timestamp(&value["observedAt"])?;
                    (at <= now).then_some((at, value))
                })
                .max_by_key(|(at, _)| *at)
            {
                let Some(plan) = evidence["plan"]
                    .as_str()
                    .filter(|plan| paid_plan_for(&entry.service, plan))
                else {
                    continue;
                };
                let Some(ends_at) =
                    billing_timestamp(&evidence["endsAt"]).filter(|end| *end > observed_at)
                else {
                    continue;
                };
                output.insert(
                    entry.id,
                    BillingEvidence {
                        provider: entry.service,
                        account_uuid,
                        plan: Some(plan.into()),
                        ends_at: Some(ends_at),
                        observed_at,
                    },
                );
            }
        }
        for entry in self
            .revocations
            .list()
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?
        {
            let value = self
                .revocations
                .secret(&entry.id)
                .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?;
            let Some(account_uuid) = value["accountUuid"]
                .as_str()
                .and_then(organization_uuid_value)
            else {
                continue;
            };
            let Some(observed_at) = billing_timestamp(&value["observedAt"]).filter(|at| *at <= now)
            else {
                continue;
            };
            if value["provider"] != entry.service
                || entry.id != billing_id_for(&entry.service, &account_uuid)
            {
                continue;
            }
            if output
                .get(&entry.id)
                .is_none_or(|positive| positive.observed_at <= observed_at)
            {
                output.insert(
                    entry.id,
                    BillingEvidence {
                        provider: entry.service,
                        account_uuid,
                        plan: None,
                        ends_at: None,
                        observed_at,
                    },
                );
            }
        }
        Ok(output.into_values().collect())
    }

    pub fn invalidate_source(
        &self,
        provider: &str,
        account_uuid: &str,
        source: &str,
    ) -> Result<(), SimpleProviderError> {
        let account_uuid = organization_uuid_value(account_uuid)
            .ok_or_else(|| billing_error(ErrorCategory::Decoding))?;
        let id = billing_id_for(provider, &account_uuid);
        let _lock = self
            .store
            .renewal_lock(&id)
            .map_err(|_| billing_error(ErrorCategory::CredentialAccess))?;
        let mut confirmations = self.confirmations(provider, &account_uuid)?;
        supersede_billing_conflicts(&mut confirmations, Utc::now());
        confirmations.remove(source);
        confirmations.remove("legacy");
        self.write_confirmations(provider, &account_uuid, confirmations)
    }

    fn confirmations(
        &self,
        provider: &str,
        account_uuid: &str,
    ) -> Result<serde_json::Map<String, Value>, SimpleProviderError> {
        let evidence = match self.store.secret(&billing_id_for(provider, account_uuid)) {
            Ok(evidence) => evidence,
            Err(AccountError::NotFound) => return Ok(Default::default()),
            Err(_) => return Err(billing_error(ErrorCategory::CredentialAccess)),
        };
        match evidence["schemaVersion"].as_u64() {
            Some(1)
                if provider == "claude"
                    && evidence["organizationUuid"].as_str() == Some(account_uuid) =>
            {
                Ok(serde_json::Map::from_iter([("legacy".into(), evidence)]))
            }
            Some(2)
                if evidence["provider"] == provider
                    && evidence["accountUuid"].as_str() == Some(account_uuid) =>
            {
                evidence["confirmations"]
                    .as_object()
                    .cloned()
                    .ok_or_else(|| billing_error(ErrorCategory::Decoding))
            }
            _ => Err(billing_error(ErrorCategory::Decoding)),
        }
    }

    fn write_confirmations(
        &self,
        provider: &str,
        account_uuid: &str,
        confirmations: serde_json::Map<String, Value>,
    ) -> Result<(), SimpleProviderError> {
        let id = billing_id_for(provider, account_uuid);
        if confirmations.is_empty() {
            return self.remove(&id);
        }
        self.store.add_login(&id, provider, "Billing", "billing", &json!({
            "schemaVersion":2,"provider":provider,"accountUuid":account_uuid,"confirmations":confirmations
        })).map(|_| ()).map_err(|_| billing_error(ErrorCategory::CredentialAccess))
    }
}

fn supersede_billing_conflicts(
    confirmations: &mut serde_json::Map<String, Value>,
    now: DateTime<Utc>,
) {
    let latest = confirmations
        .values()
        .filter_map(|evidence| {
            let checked = billing_timestamp(&evidence["observedAt"])?;
            (checked <= now).then_some((checked, evidence))
        })
        .max_by_key(|(checked, _)| *checked)
        .map(|(_, evidence)| {
            (
                evidence["plan"].clone(),
                billing_timestamp(&evidence["endsAt"]),
            )
        });
    if let Some((plan, end)) = latest {
        confirmations.retain(|_, evidence| {
            (evidence["plan"] == plan && billing_timestamp(&evidence["endsAt"]) == end)
                || billing_timestamp(&evidence["observedAt"]).is_some_and(|checked| checked > now)
        });
    }
}

fn latest_billing_term<'a>(
    evidence: impl Iterator<Item = &'a Value>,
    now: DateTime<Utc>,
) -> Option<PlanTerm> {
    evidence
        .filter_map(|evidence| {
            let checked = billing_timestamp(&evidence["observedAt"])?;
            (checked <= now).then_some((checked, evidence))
        })
        .max_by_key(|(checked, _)| *checked)
        .and_then(|(_, evidence)| evidence_term(evidence, now))
}

fn evidence_term(evidence: &Value, now: DateTime<Utc>) -> Option<PlanTerm> {
    let ends_at = billing_timestamp(&evidence["endsAt"])?;
    let checked_at = billing_timestamp(&evidence["observedAt"])?;
    (ends_at > now && checked_at <= now).then_some(PlanTerm::Stated {
        ends_at,
        checked_at: Some(checked_at),
    })
}

fn paid_plan_for(provider: &str, plan: &str) -> bool {
    match provider {
        "claude" => recognized_paid_plan(plan),
        "codex" => {
            !plan.trim().is_empty()
                && !matches!(
                    plan.trim().to_ascii_lowercase().as_str(),
                    "free" | "unknown"
                )
        }
        _ => false,
    }
}

fn organization_uuid_value(raw: &str) -> Option<String> {
    uuid::Uuid::parse_str(raw.trim())
        .ok()
        .filter(|id| !id.is_nil())
        .map(|id| id.to_string())
}

fn billing_id(organization_uuid: &str) -> String {
    billing_id_for("claude", organization_uuid)
}

fn billing_id_for(provider: &str, account_uuid: &str) -> String {
    let hash: String = Sha256::digest(account_uuid.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{provider}@{hash}")
}

pub(crate) fn codex_billing_account(document: &Value) -> Option<String> {
    let explicit = document
        .pointer("/tokens/account_id")
        .filter(|value| !value.is_null());
    let parse = |value: &Value| organization_uuid_value(value.as_str()?);
    let mut account = match explicit {
        Some(value) => Some(parse(value)?),
        None => None,
    };
    for field in ["id_token", "access_token"] {
        let Some(claims) = document["tokens"][field].as_str().and_then(jwt_claims) else {
            continue;
        };
        let Some(claimed) = claims
            .pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id")
            .filter(|value| !value.is_null())
        else {
            continue;
        };
        let claimed = parse(claimed)?;
        if account.as_ref().is_some_and(|account| account != &claimed) {
            return None;
        }
        account = Some(claimed);
    }
    account
}

fn paid_plan(raw: &str, tier: Option<&str>) -> Option<String> {
    let raw = raw.trim().to_ascii_lowercase();
    let raw = raw.strip_prefix("claude_").unwrap_or(&raw);
    matches!(raw, "pro" | "max" | "ultra" | "team").then(|| crate::mapping::claude_plan(raw, tier))
}

fn recognized_paid_plan(plan: &str) -> bool {
    let mut parts = plan.split_whitespace();
    matches!(parts.next(), Some("Pro" | "Max" | "Ultra" | "Team"))
        && parts.next().is_none_or(|multiplier| {
            multiplier
                .strip_suffix('x')
                .is_some_and(|number| number.parse::<u32>().is_ok())
        })
        && parts.next().is_none()
}

fn billing_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?.trim())
        .ok()
        .map(|date| date.with_timezone(&Utc))
}

fn billing_error(category: ErrorCategory) -> SimpleProviderError {
    SimpleProviderError::new(category, "Billing confirmation is unavailable.")
}

pub(crate) fn from_document(kind: ProviderKind, document: &Value) -> Option<PlanTerm> {
    if kind != ProviderKind::Codex {
        return None;
    }
    let claims = document["tokens"]["id_token"]
        .as_str()
        .and_then(jwt_claims)?;
    let auth = &claims["https://api.openai.com/auth"];
    if !auth["chatgpt_account_id"].is_null() && codex_billing_account(document).is_none() {
        return None;
    }
    if auth["chatgpt_plan_type"]
        .as_str()
        .is_some_and(|plan| plan.eq_ignore_ascii_case("free"))
    {
        return None;
    }
    Some(PlanTerm::Stated {
        ends_at: timestamp(&auth["chatgpt_subscription_active_until"])?,
        checked_at: timestamp(&auth["chatgpt_subscription_last_checked"]),
    })
}

pub(crate) fn codex_plan(document: &Value) -> Option<String> {
    let claims = document["tokens"]["id_token"]
        .as_str()
        .and_then(jwt_claims)?;
    claims["https://api.openai.com/auth"]["chatgpt_plan_type"]
        .as_str()
        .and_then(crate::mapping::codex_plan)
}

pub(crate) fn confirmed_term(
    term: Option<PlanTerm>,
    stored_plan: Option<&str>,
    live_plan: Option<&str>,
    now: DateTime<Utc>,
) -> Option<PlanTerm> {
    if !stored_plan.zip(live_plan).is_some_and(|(stored, live)| {
        !live.trim().is_empty() && !live.eq_ignore_ascii_case("free") && stored == live
    }) {
        return None;
    }
    match term {
        Some(PlanTerm::Stated {
            ends_at,
            checked_at: Some(checked_at),
        }) if ends_at > now && checked_at <= now && now - checked_at < TERM_RECHECK => {
            Some(PlanTerm::Stated {
                ends_at,
                checked_at: Some(checked_at),
            })
        }
        _ => None,
    }
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.as_str()?.trim();
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(date.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
        .ok()
        .map(|date| date.and_utc())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProfileSubscription {
    pub(crate) plan: Option<String>,
    pub(crate) organization_uuid: Option<String>,
    inactive: bool,
    started_at: Option<DateTime<Utc>>,
    pub(crate) checked_at: DateTime<Utc>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MonthlyRenewal {
    plan: String,
    subscription_created_at: DateTime<Utc>,
    paid_on: NaiveDate,
    renews_on: Option<NaiveDate>,
}

impl MonthlyRenewal {
    fn end_on(&self, today: NaiveDate) -> Option<NaiveDate> {
        if self.paid_on > today
            || self
                .renews_on
                .is_some_and(|day| self.paid_on.checked_add_months(Months::new(1)) != Some(day))
        {
            return None;
        }
        let months = (today.year() - self.paid_on.year()) * 12 + today.month() as i32
            - self.paid_on.month() as i32;
        let months = months.max(1) as u32;
        let day = self.paid_on.checked_add_months(Months::new(months))?;
        if day < today {
            self.paid_on.checked_add_months(Months::new(months + 1))
        } else {
            Some(day)
        }
    }
}

impl ProfileSubscription {
    fn configured_term(&self, config: &Value, now: DateTime<Utc>) -> Option<PlanTerm> {
        self.estimated_term(now)?;
        let key = billing_id(self.organization_uuid.as_deref()?);
        let entry: MonthlyRenewal =
            serde_json::from_value(config["claudeRenewals"].get(key)?.clone()).ok()?;
        if Some(entry.plan.as_str()) != self.plan.as_deref()
            || Some(entry.subscription_created_at) != self.started_at
            || entry.paid_on
                < entry
                    .subscription_created_at
                    .with_timezone(&Local)
                    .date_naive()
        {
            return None;
        }
        let ends_on = entry.end_on(self.checked_at.with_timezone(&Local).date_naive())?;
        Some(PlanTerm::BillingDay {
            paid_on: entry.paid_on,
            ends_on,
            estimated: entry.renews_on != Some(ends_on),
            checked_at: self.checked_at,
        })
    }

    pub(crate) fn local_term(&self, now: DateTime<Utc>) -> Option<PlanTerm> {
        let contents = std::fs::read(uc_core::paths::user_config_file()).ok()?;
        self.configured_term(&serde_json::from_slice(&contents).ok()?, now)
    }

    pub(crate) fn estimated_term(&self, now: DateTime<Utc>) -> Option<PlanTerm> {
        if self.inactive
            || self.checked_at > now
            || now - self.checked_at >= PROFILE_RECHECK
            || !self.plan.as_deref().is_some_and(recognized_paid_plan)
        {
            return None;
        }
        Some(PlanTerm::MonthlyFrom {
            started_at: self
                .started_at
                .filter(|started| *started <= self.checked_at)?,
            checked_at: Some(self.checked_at),
        })
    }

    pub(crate) fn confirmed_term(
        &self,
        periods: Option<&BillingPeriods>,
        now: DateTime<Utc>,
    ) -> Option<PlanTerm> {
        let periods = periods?;
        let organization_uuid = self.organization_uuid.as_deref()?;
        if self.checked_at > now || now - self.checked_at >= PROFILE_RECHECK {
            return None;
        }
        if self.inactive || self.plan.as_deref() == Some("Free") {
            let _ = periods.invalidate_for_at("claude", organization_uuid, self.checked_at);
            return None;
        }
        periods.get(organization_uuid, self.plan.as_deref(), now)
    }
}

fn subscription(profile: &Value, now: DateTime<Utc>) -> Result<ProfileSubscription, ()> {
    let organization = profile["organization"].as_object().ok_or(())?;
    let plan = organization
        .get("organization_type")
        .filter(|value| !value.is_null())
        .map(|value| {
            let raw = value
                .as_str()
                .filter(|raw| !raw.trim().is_empty())
                .ok_or(())?;
            let raw = raw.strip_prefix("claude_").unwrap_or(raw);
            if raw.eq_ignore_ascii_case("max")
                && organization
                    .get("plan_display_name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case("ultra"))
            {
                return Ok("Ultra".to_owned());
            }
            Ok::<_, ()>(crate::mapping::claude_plan(
                raw,
                organization.get("rate_limit_tier").and_then(Value::as_str),
            ))
        })
        .transpose()?;
    let organization_uuid = organization
        .get("uuid")
        .and_then(Value::as_str)
        .and_then(organization_uuid_value);
    let inactive = organization
        .get("subscription_status")
        .and_then(Value::as_str)
        .is_some_and(|status| {
            matches!(
                status.trim().to_ascii_lowercase().as_str(),
                "inactive" | "canceled" | "cancelled" | "expired"
            )
        });
    Ok(ProfileSubscription {
        plan,
        organization_uuid,
        inactive,
        started_at: organization
            .get("subscription_created_at")
            .and_then(timestamp),
        checked_at: now,
    })
}

#[derive(Default)]
pub(crate) struct ProfileTerm {
    cached: tokio::sync::Mutex<Option<CachedTerm>>,
}

struct CachedTerm {
    fingerprint: [u8; 32],
    next_check: DateTime<Utc>,
    subscription: Option<ProfileSubscription>,
}

impl ProfileTerm {
    pub(crate) async fn clear_profile(&self) {
        *self.cached.lock().await = None;
    }

    pub(crate) async fn seed(&self, access_token: &str, profile: &Value, now: DateTime<Utc>) {
        if let Ok(subscription) = subscription(profile, now) {
            *self.cached.lock().await = Some(CachedTerm {
                fingerprint: Sha256::digest(access_token.as_bytes()).into(),
                next_check: now + PROFILE_RECHECK,
                subscription: Some(subscription),
            });
        }
    }

    pub(crate) async fn peek(&self) -> Option<ProfileSubscription> {
        self.cached
            .lock()
            .await
            .as_ref()
            .and_then(|entry| entry.subscription.clone())
    }

    pub(crate) async fn get(
        &self,
        http: &SharedHttpClient,
        access_token: &str,
        now: DateTime<Utc>,
    ) -> Option<ProfileSubscription> {
        let fingerprint: [u8; 32] = Sha256::digest(access_token.as_bytes()).into();
        let mut cached = self.cached.lock().await;
        if cached
            .as_ref()
            .is_some_and(|entry| entry.fingerprint != fingerprint)
        {
            *cached = None;
        }
        if let Some(entry) = cached.as_ref().filter(|entry| now < entry.next_check) {
            return entry.subscription.clone();
        }
        let previous = cached.take().and_then(|entry| entry.subscription);
        let (subscription, next_check) = match profile_subscription(http, access_token, now).await {
            Ok(subscription) => (Some(subscription), now + PROFILE_RECHECK),
            Err(failure) => {
                let previous = previous.filter(|_| !failure.authentication_rejected);
                (previous, now + failure.retry_after)
            }
        };
        *cached = Some(CachedTerm {
            fingerprint,
            next_check,
            subscription: subscription.clone(),
        });
        subscription
    }
}

struct ProfileFailure {
    retry_after: chrono::Duration,
    authentication_rejected: bool,
}

impl ProfileFailure {
    fn retry() -> Self {
        Self {
            retry_after: PROFILE_RETRY,
            authentication_rejected: false,
        }
    }
}

async fn profile_subscription(
    http: &SharedHttpClient,
    access_token: &str,
    now: DateTime<Utc>,
) -> Result<ProfileSubscription, ProfileFailure> {
    let request = HttpRequest::get(PROFILE_URL)
        .bearer(access_token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .timeout(PROFILE_TIMEOUT);
    let response = tokio::time::timeout(PROFILE_TIMEOUT, http.send(request))
        .await
        .map_err(|_| ProfileFailure::retry())?
        .map_err(|_| ProfileFailure::retry())?;
    if !response.is_success() {
        let retry_after = if response.status == 429 {
            chrono::Duration::seconds(
                response
                    .header("retry-after")
                    .and_then(|value| value.parse::<i64>().ok())
                    .filter(|seconds| *seconds > 0)
                    .unwrap_or(300)
                    .min(86400),
            )
        } else {
            PROFILE_RETRY
        };
        return Err(ProfileFailure {
            retry_after,
            authentication_rejected: matches!(response.status, 401 | 403),
        });
    }
    let profile: Value = response.json().map_err(|_| ProfileFailure::retry())?;
    subscription(&profile, now).map_err(|_| ProfileFailure::retry())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use chrono::TimeZone;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 9, 1, 0, 0).unwrap()
    }

    #[test]
    fn a_free_login_never_retains_a_paid_date() {
        let claims = json!({"https://api.openai.com/auth":{"chatgpt_plan_type":"free", "chatgpt_subscription_active_until":"2026-11-01T00:00:00Z"}});
        let document = json!({"tokens":{"id_token": format!("header.{}.signature", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()))}});
        assert_eq!(from_document(ProviderKind::Codex, &document), None);
    }

    #[test]
    fn a_live_paid_profile_does_not_state_a_billing_term_from_a_historical_start() {
        let profile = json!({"organization":{"organization_type":"claude_pro", "subscription_created_at":"2026-07-31T00:00:00Z"}});
        let current = subscription(&profile, now()).unwrap();
        assert_eq!(current.plan.as_deref(), Some("Pro"));
        assert_eq!(current.checked_at, now());
        assert_eq!(current.confirmed_term(None, now()), None);
        assert_eq!(
            from_document(
                ProviderKind::Claude,
                &json!({"oauthAccount":{"subscriptionCreatedAt":"2026-07-31T00:00:00Z"}})
            ),
            None
        );
        assert_eq!(
            subscription(&json!({"organization":{}}), now())
                .unwrap()
                .plan,
            None
        );
        assert!(subscription(&json!({}), now()).is_err());
    }

    #[test]
    fn local_renewals_require_the_same_fresh_subscription_and_keep_dates_separate_from_times() {
        let org = "00000000-0000-4000-8000-000000000013";
        let start = "2026-07-13T15:56:00Z";
        let mut data = json!({"organization":{
            "uuid":org,"organization_type":"claude_max","plan_display_name":"Ultra",
            "rate_limit_tier":"default_claude_max_20x","subscription_created_at":start
        }});
        let profile = subscription(&data, now()).unwrap();
        assert_eq!(profile.plan.as_deref(), Some("Ultra"));
        assert_eq!(paid_plan("claude_ultra", None), profile.plan);
        let key = billing_id(org);
        let mut entry = json!({"plan":"Ultra","subscriptionCreatedAt":start,"paidOn":"2026-09-18"});
        let config = |value: &Value| json!({"claudeRenewals":{(key.clone()):value}});
        let expected = |estimated| {
            Some(PlanTerm::BillingDay {
                paid_on: NaiveDate::from_ymd_opt(2026, 9, 18).unwrap(),
                ends_on: NaiveDate::from_ymd_opt(2026, 10, 18).unwrap(),
                estimated,
                checked_at: now(),
            })
        };
        assert_eq!(
            profile.configured_term(&config(&entry), now()),
            expected(true)
        );
        entry["renewsOn"] = json!("2026-10-18");
        assert_eq!(
            profile.configured_term(&config(&entry), now()),
            expected(false)
        );
        assert_eq!(
            profile.configured_term(&config(&entry), now() + PROFILE_RECHECK),
            None
        );
        let later = now() + chrono::Duration::days(30);
        assert!(
            matches!(subscription(&data, later).unwrap().configured_term(&config(&entry), later),
            Some(PlanTerm::BillingDay {estimated: true, ends_on, ..}) if ends_on == NaiveDate::from_ymd_opt(2026, 11, 18).unwrap())
        );
        for (field, value) in [
            ("uuid", "00000000-0000-4000-8000-000000000014"),
            ("plan_display_name", "Max"),
            ("organization_type", "claude_free"),
            ("subscription_created_at", "2026-09-09T01:00:00Z"),
            ("subscription_status", "expired"),
        ] {
            let original = data["organization"][field].clone();
            data["organization"][field] = json!(value);
            assert_eq!(
                subscription(&data, now())
                    .unwrap()
                    .configured_term(&config(&entry), now()),
                None
            );
            data["organization"][field] = original;
        }
        for bad_date in ["2026-10-19", "2026-09-31", "invalid"] {
            entry["renewsOn"] = json!(bad_date);
            assert_eq!(profile.configured_term(&config(&entry), now()), None);
        }
    }

    #[test]
    fn local_renewals_clamp_short_months_without_changing_the_billing_day() {
        let schedule = MonthlyRenewal {
            plan: "Pro".into(),
            subscription_created_at: now(),
            paid_on: NaiveDate::from_ymd_opt(2027, 1, 31).unwrap(),
            renews_on: None,
        };
        for (today, end) in [
            ("2027-01-30", None),
            ("2027-02-28", Some("2027-02-28")),
            ("2027-03-01", Some("2027-03-31")),
            ("2028-02-27", Some("2028-02-29")),
        ] {
            assert_eq!(
                schedule.end_on(today.parse().unwrap()),
                end.map(|s| s.parse().unwrap())
            );
        }
    }

    #[test]
    fn a_fresh_paid_profile_estimates_a_monthly_period_only_while_no_billing_date_is_confirmed() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let org = "00000000-0000-4000-8000-000000000001";
        let paid = |extra: Value| {
            let mut organization = json!({"uuid":org, "organization_type":"claude_max", "subscription_created_at":"2026-07-31T03:40:09Z"});
            organization
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            subscription(&json!({"organization":organization}), now()).unwrap()
        };
        let current = paid(json!({}));
        let estimate = Some(PlanTerm::MonthlyFrom {
            started_at: Utc.with_ymd_and_hms(2026, 7, 31, 3, 40, 9).unwrap(),
            checked_at: Some(now()),
        });
        assert_eq!(current.estimated_term(now()), estimate);
        assert_eq!(current.estimated_term(now() + PROFILE_RECHECK), None);
        assert_eq!(
            current.estimated_term(now() - chrono::Duration::seconds(1)),
            None
        );
        for unverifiable in [
            json!({"subscription_status":"canceled"}),
            json!({"organization_type":"claude_free"}),
            json!({"organization_type":"claude_unknown"}),
            json!({"subscription_created_at":null}),
            json!({"subscription_created_at":"July"}),
            json!({"subscription_created_at":"2026-11-01T00:00:00Z"}),
        ] {
            assert_eq!(paid(unverifiable).estimated_term(now()), None);
        }
        let end = now() + chrono::Duration::days(20);
        periods
            .save_from("claude", org, "Max", Some(end), now(), "browser")
            .unwrap();
        assert_eq!(
            current.confirmed_term(Some(&periods), now()),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now())
            })
        );
    }

    #[test]
    fn historical_starts_never_establish_the_current_cycle_after_a_resubscription() {
        let resubscribed_at = Utc.with_ymd_and_hms(2026, 10, 3, 7, 3, 48).unwrap();
        let observed_at = resubscribed_at + chrono::Duration::days(1);
        for plan in ["claude_pro", "claude_max", "claude_team"] {
            for started in [
                "2026-07-31T03:40:09Z",
                "2026-07-31T03:40:09.000000Z",
                "2026-07-31T10:40:09+07:00",
                "2026-07-31T03:40:09",
                "2026-07-31T03:40:09.000",
            ] {
                let profile = json!({"organization":{"organization_type":plan, "subscription_created_at":started, "subscription_status":"active", "cancel_at_period_end":true}});
                let current = subscription(&profile, observed_at).unwrap();
                assert_eq!(current.checked_at, observed_at);
                assert_eq!(
                    current.confirmed_term(None, observed_at),
                    None,
                    "{plan} {started}"
                );
            }
        }
        for organization in [
            json!({"organization_type":"claude_free", "subscription_created_at":"2026-07-31T00:00:00Z"}),
            json!({"organization_type":"claude_unknown", "subscription_created_at":"2026-07-31T00:00:00Z"}),
            json!({"subscription_created_at":"2026-07-31T00:00:00Z"}),
            json!({"organization_type":"claude_pro"}),
            json!({"organization_type":"claude_pro", "subscription_created_at":null}),
            json!({"organization_type":"claude_pro", "subscription_created_at":"July"}),
            json!({"organization_type":"claude_pro", "subscription_created_at":"2026-11-01T00:00:00Z"}),
        ] {
            assert_eq!(
                subscription(&json!({"organization":organization}), now())
                    .unwrap()
                    .confirmed_term(None, now()),
                None
            );
        }
        for status in ["inactive", "canceled", "cancelled", "expired", " CANCELED "] {
            let profile = json!({"organization":{"organization_type":"claude_max", "subscription_created_at":"2026-07-31T00:00:00Z", "subscription_status":status}});
            assert_eq!(
                subscription(&profile, now())
                    .unwrap()
                    .confirmed_term(None, now()),
                None
            );
        }
    }

    #[test]
    fn refreshing_a_profile_preserves_the_original_billing_confirmation_until_its_end() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let organization_uuid = "00000000-0000-4000-8000-000000000001";
        let profile = json!({"organization":{"uuid":organization_uuid, "organization_type":"claude_max", "subscription_created_at":"2026-07-31T00:00:00Z"}});
        let current = subscription(&profile, now()).unwrap();
        let term = PlanTerm::Stated {
            ends_at: now() + chrono::Duration::days(20),
            checked_at: Some(now()),
        };
        periods.save(organization_uuid, "claude_max", None, &json!({"status":"active", "next_charge_at":(now() + chrono::Duration::days(20)).to_rfc3339()}), now()).unwrap();
        assert_eq!(
            current.confirmed_term(Some(&periods), now()),
            Some(term.clone())
        );
        let later = now() + chrono::Duration::days(3);
        assert_eq!(current.confirmed_term(Some(&periods), later), None);
        let refreshed = subscription(&profile, later).unwrap();
        assert_eq!(refreshed.plan.as_deref(), Some("Max"));
        assert_eq!(refreshed.checked_at, later);
        assert_eq!(refreshed.confirmed_term(Some(&periods), later), Some(term));
    }

    #[test]
    fn incomplete_plan_reads_preserve_the_original_billing_confirmation_for_a_later_match() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let account = "00000000-0000-4000-8000-000000000001";
        let later = now() + chrono::Duration::minutes(10);
        let end = now() + chrono::Duration::days(24);
        let original = Some(PlanTerm::Stated {
            ends_at: end,
            checked_at: Some(now()),
        });
        for (provider, plan) in [("claude", "Pro"), ("codex", "Plus")] {
            periods
                .save_from(provider, account, plan, Some(end), now(), "browser")
                .unwrap();
            for incomplete in [None, Some("Unknown"), Some("")] {
                assert_eq!(periods.get_for(provider, account, incomplete, later), None);
                assert_eq!(
                    periods.get_for(provider, account, Some(plan), later),
                    original
                );
            }
        }
        for plan in [Value::Null, json!("claude_unknown")] {
            let profile = json!({"organization":{"uuid":account, "organization_type":plan}});
            let subscription = subscription(&profile, later).unwrap();
            assert_eq!(subscription.confirmed_term(Some(&periods), later), None);
            assert_eq!(periods.peek_for("claude", account, later), original);
        }
        let profile = json!({"organization":{"uuid":account, "subscription_status":"inactive"}});
        assert_eq!(
            subscription(&profile, later)
                .unwrap()
                .confirmed_term(Some(&periods), later),
            None
        );
        assert_eq!(periods.peek_for("claude", account, later), None);
        assert_eq!(periods.peek_for("codex", account, later), original);
    }

    #[test]
    fn billing_dates_are_exact_encrypted_and_bound_to_the_current_paid_organization() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let org = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let end = now() + chrono::Duration::days(24);
        periods.save(org, "claude_max", Some("default_claude_max_20x"),
            &json!({"status":"active", "next_charge_at":end.to_rfc3339(), "subscription_created_at":"2026-07-31T00:00:00Z", "sessionKey":"must-not-be-stored"}), now()).unwrap();
        let term = PlanTerm::Stated {
            ends_at: end,
            checked_at: Some(now()),
        };
        assert_eq!(periods.get(org, Some("Max 20x"), now()), Some(term));
        assert_eq!(periods.get(other, Some("Max 20x"), now()), None);
        let evidence = periods.store.secret(&billing_id(org)).unwrap();
        assert_eq!(evidence.as_object().unwrap().len(), 5);
        assert!(evidence.get("sessionKey").is_none());
        assert!(evidence.get("subscription_created_at").is_none());
        assert_eq!(periods.get(org, Some("Max 5x"), now()), None);
        assert!(periods.store.secret(&billing_id(org)).is_err());
    }

    #[test]
    fn billing_requires_active_explicit_future_dates_and_never_rolls_an_old_cycle() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let org = "00000000-0000-4000-8000-000000000001";
        let end = now() + chrono::Duration::days(2);
        let active = json!({"status":"active", "next_charge_at":end.to_rfc3339()});
        for invalid in [
            json!({"status":"active", "next_charge_date":"2026-11-03"}),
            json!({"status":"inactive", "next_charge_at":end.to_rfc3339()}),
            json!({"status":"canceled", "next_charge_at":end.to_rfc3339()}),
            json!({"status":"active", "next_charge_at":"bad-date"}),
            json!({"status":"active", "next_charge_at":now().to_rfc3339()}),
        ] {
            let case_directory = tempfile::tempdir().unwrap();
            let periods = BillingPeriods::new(case_directory.path());
            periods
                .save(org, "claude_pro", None, &active, now())
                .unwrap();
            periods
                .save(org, "claude_pro", None, &invalid, now())
                .unwrap();
            assert_eq!(periods.get(org, Some("Pro"), now()), None);
        }
        periods
            .save(org, "claude_pro", None, &active, now())
            .unwrap();
        assert_eq!(
            periods.get(org, Some("Pro"), now() - chrono::Duration::seconds(1)),
            None
        );
        assert_eq!(
            periods.get(org, Some("Pro"), now() + TERM_RECHECK),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now())
            })
        );
        assert_eq!(periods.get(org, Some("Pro"), end), None);
        assert_eq!(periods.get(org, Some("Free"), now()), None);
        assert!(
            periods
                .save("not-an-organization", "claude_pro", None, &active, now())
                .is_err()
        );
        assert!(
            periods
                .save(
                    "00000000-0000-0000-0000-000000000000",
                    "claude_pro",
                    None,
                    &active,
                    now()
                )
                .is_err()
        );
    }

    #[test]
    fn ending_an_active_subscription_uses_its_explicit_end_instead_of_a_later_charge() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let org = "00000000-0000-4000-8000-000000000001";
        let end = now() + chrono::Duration::days(2);
        periods
            .save(
                org,
                "claude_pro",
                None,
                &json!({
                    "status":"active", "plan_ending_at":end.to_rfc3339(),
                    "next_charge_at":(end + chrono::Duration::days(30)).to_rfc3339()
                }),
                now(),
            )
            .unwrap();
        assert_eq!(
            periods.get(org, Some("Pro"), now()),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now())
            })
        );
    }

    #[test]
    fn billing_sources_and_providers_keep_independent_original_confirmations() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let account = "00000000-0000-4000-8000-000000000001";
        let end = now() + chrono::Duration::days(24);
        let newer = now() + chrono::Duration::minutes(5);
        periods
            .save_from("codex", account, "Pro 5x", Some(end), now(), "browser")
            .unwrap();
        periods
            .save_from(
                "codex",
                account,
                "Pro 5x",
                Some(end),
                newer,
                "session:fixture",
            )
            .unwrap();
        periods
            .save_from("claude", account, "Max 20x", Some(end), now(), "browser")
            .unwrap();
        assert_eq!(
            periods.get_for("codex", account, Some("Pro 5x"), newer),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(newer)
            })
        );
        periods
            .invalidate_source("codex", account, "session:fixture")
            .unwrap();
        assert_eq!(
            periods.get_for("codex", account, Some("Pro 5x"), newer),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now())
            })
        );
        assert_eq!(
            periods.get(account, Some("Max 20x"), newer),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now())
            })
        );
        periods
            .enable_browser_for("codex", &[account.into()])
            .unwrap();
        assert!(periods.browser_enabled_for("codex"));
        assert!(!periods.browser_enabled());
        assert_eq!(periods.browser_accounts("codex"), [account]);
        assert!(periods.browser_organizations().is_empty());
        let saved = periods
            .store
            .secret(&billing_id_for("codex", account))
            .unwrap();
        assert_eq!(saved.as_object().unwrap().len(), 4);
        assert_eq!(
            saved["confirmations"]["browser"].as_object().unwrap().len(),
            3
        );
        assert_eq!(periods.get_for("codex", account, Some("Free"), newer), None);
        assert!(
            periods
                .store
                .secret(&billing_id_for("codex", account))
                .is_err()
        );
        assert!(periods.get(account, Some("Max 20x"), newer).is_some());
    }

    #[test]
    fn persisted_billing_survives_days_without_refresh_until_the_exact_paid_through_time() {
        let directory = tempfile::tempdir().unwrap();
        let account = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let end = now() + chrono::Duration::days(24);
        let later = now() + chrono::Duration::days(3);
        for (provider, plan) in [("claude", "Pro"), ("codex", "Pro 5x")] {
            BillingPeriods::new(directory.path())
                .save_from(provider, account, plan, Some(end), now(), "browser")
                .unwrap();
            let periods = BillingPeriods::new(directory.path());
            let original = Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now()),
            });
            assert_eq!(
                periods.get_for(provider, account, Some(plan), later),
                original
            );
            assert_eq!(periods.peek_for(provider, account, later), original);
            assert_eq!(periods.get_for(provider, other, Some(plan), later), None);
            assert_eq!(
                periods.get_for(
                    provider,
                    account,
                    Some(plan),
                    now() - chrono::Duration::seconds(1)
                ),
                None
            );
            assert_eq!(
                periods.get_for(
                    provider,
                    account,
                    Some(plan),
                    end - chrono::Duration::seconds(1)
                ),
                original
            );
            assert_eq!(periods.get_for(provider, account, Some(plan), end), None);
            assert_eq!(
                periods.peek_for(provider, account, end + chrono::Duration::days(30)),
                None
            );
        }
    }

    #[test]
    fn preexisting_conflicting_billing_sources_do_not_revive_an_expired_newer_term() {
        let directory = tempfile::tempdir().unwrap();
        let account = "00000000-0000-4000-8000-000000000001";
        let current = now() + chrono::Duration::days(3);
        let end = current + chrono::Duration::days(10);
        let evidence = |ends: DateTime<Utc>, checked: DateTime<Utc>, plan: &str| json!({"plan":plan,"endsAt":ends.to_rfc3339(),"observedAt":checked.to_rfc3339()});
        for (provider, plan) in [("claude", "Pro"), ("codex", "Pro 5x")] {
            let periods = BillingPeriods::new(directory.path());
            let mut confirmations = serde_json::Map::from_iter([
                ("old".into(), evidence(end, now(), plan)),
                (
                    "future".into(),
                    evidence(end, current + chrono::Duration::days(1), plan),
                ),
            ]);
            periods
                .write_confirmations(provider, account, confirmations.clone())
                .unwrap();
            let original = Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(now()),
            });
            assert_eq!(
                periods.get_for(provider, account, Some(plan), current),
                original
            );
            assert_eq!(periods.peek_for(provider, account, current), original);
            confirmations.insert(
                "new".into(),
                evidence(current, current - chrono::Duration::days(1), plan),
            );
            periods
                .write_confirmations(provider, account, confirmations.clone())
                .unwrap();
            assert_eq!(
                periods.get_for(provider, account, Some(plan), current),
                None
            );
            assert_eq!(periods.peek_for(provider, account, current), None);
            periods
                .save_from(provider, account, plan, None, current, "unrelated")
                .unwrap();
            assert_eq!(
                periods.get_for(provider, account, Some(plan), current),
                None
            );
            confirmations.remove("future");
            periods
                .write_confirmations(provider, account, confirmations)
                .unwrap();
            periods.invalidate_source(provider, account, "new").unwrap();
            assert_eq!(periods.peek_for(provider, account, current), None);
        }
    }

    #[test]
    fn later_billing_evidence_keeps_agreeing_sources_and_supersedes_conflicting_dates() {
        let directory = tempfile::tempdir().unwrap();
        let account = "00000000-0000-4000-8000-000000000001";
        let end = now() + chrono::Duration::days(24);
        let later = now() + chrono::Duration::days(3);
        let shortened_end = later + chrono::Duration::days(2);
        for (provider, plan) in [("claude", "Pro"), ("codex", "Pro 5x")] {
            let periods = BillingPeriods::new(directory.path());
            periods
                .save_from(provider, account, plan, Some(end), now(), "browser")
                .unwrap();
            let mut confirmations = periods.confirmations(provider, account).unwrap();
            confirmations["browser"]["endsAt"] = json!(
                end.with_timezone(&chrono::FixedOffset::east_opt(7 * 3600).unwrap())
                    .to_rfc3339()
            );
            periods
                .write_confirmations(provider, account, confirmations)
                .unwrap();
            periods
                .save_from(provider, account, plan, Some(end), later, "session:fixture")
                .unwrap();
            periods
                .invalidate_source(provider, account, "session:fixture")
                .unwrap();
            assert_eq!(
                periods.get_for(provider, account, Some(plan), later),
                Some(PlanTerm::Stated {
                    ends_at: end,
                    checked_at: Some(now())
                })
            );
            periods
                .save_from(
                    provider,
                    account,
                    plan,
                    Some(shortened_end),
                    later,
                    "session:fixture",
                )
                .unwrap();
            periods
                .save_from(provider, account, plan, Some(end), now(), "delayed:fixture")
                .unwrap();
            periods
                .save_from(provider, account, plan, None, now(), "session:fixture")
                .unwrap();
            assert_eq!(
                periods.get_for(provider, account, Some(plan), later),
                Some(PlanTerm::Stated {
                    ends_at: shortened_end,
                    checked_at: Some(later)
                })
            );
            periods
                .invalidate_source(provider, account, "session:fixture")
                .unwrap();
            assert_eq!(periods.get_for(provider, account, Some(plan), later), None);
            periods
                .save_from(provider, account, plan, Some(end), now(), "browser")
                .unwrap();
            periods
                .save_from(
                    provider,
                    account,
                    plan,
                    Some(shortened_end),
                    later,
                    "session:fixture",
                )
                .unwrap();
            assert_eq!(
                periods.get_for(provider, account, Some(plan), shortened_end),
                None
            );
            periods
                .save_from(
                    provider,
                    account,
                    plan,
                    None,
                    shortened_end,
                    "unrelated:fixture",
                )
                .unwrap();
            assert_eq!(periods.peek_for(provider, account, shortened_end), None);
            periods
                .save_from(provider, account, plan, None, later, "browser")
                .unwrap();
            assert_eq!(periods.peek_for(provider, account, later), None);
            for (index, live_plan) in ["Team", "Free"].into_iter().enumerate() {
                let observed = later + chrono::Duration::seconds(2 * index as i64 + 1);
                periods
                    .save_from(provider, account, plan, Some(end), observed, "browser")
                    .unwrap();
                assert!(periods.peek_for(provider, account, observed).is_some());
                let next = observed + chrono::Duration::seconds(1);
                assert_eq!(
                    periods.get_for(provider, account, Some(live_plan), next),
                    None
                );
                assert_eq!(periods.peek_for(provider, account, next), None);
            }
            periods
                .save_from(provider, account, plan, Some(end), now(), "browser")
                .unwrap();
            periods.invalidate_for(provider, account).unwrap();
            assert_eq!(periods.peek_for(provider, account, later), None);
        }
    }

    #[test]
    fn migrating_legacy_billing_does_not_change_its_verification_time() {
        let directory = tempfile::tempdir().unwrap();
        let periods = BillingPeriods::new(directory.path());
        let org = "00000000-0000-4000-8000-000000000001";
        let end = now() + chrono::Duration::days(24);
        periods
            .save(
                org,
                "claude_pro",
                None,
                &json!({"status":"active","next_charge_at":end.to_rfc3339()}),
                now(),
            )
            .unwrap();
        let newer = now() + chrono::Duration::minutes(5);
        periods
            .save_from("claude", org, "Pro", Some(end), newer, "browser")
            .unwrap();
        let saved = periods.store.secret(&billing_id(org)).unwrap();
        assert_eq!(saved["schemaVersion"], 2);
        assert_eq!(
            saved["confirmations"]["legacy"]["observedAt"],
            now().to_rfc3339()
        );
        periods
            .invalidate_source("claude", org, "unrelated-session")
            .unwrap();
        assert_eq!(
            periods.get(org, Some("Pro"), newer),
            Some(PlanTerm::Stated {
                ends_at: end,
                checked_at: Some(newer)
            })
        );
        periods
            .save_from("claude", org, "Pro", None, newer, "browser")
            .unwrap();
        assert_eq!(periods.get(org, Some("Pro"), newer), None);
    }

    #[test]
    fn codex_billing_account_requires_consistent_non_nil_credential_identity() {
        let account = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let document = |explicit: Value, claimed: Value| {
            let claims = json!({"https://api.openai.com/auth":{"chatgpt_account_id":claimed}});
            json!({"tokens":{"account_id":explicit,"id_token":format!("header.{}.signature", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()))}})
        };
        for (explicit, claimed) in [
            (json!(account), json!(account)),
            (json!(account), Value::Null),
            (Value::Null, json!(account)),
        ] {
            assert_eq!(
                codex_billing_account(&document(explicit, claimed)).as_deref(),
                Some(account)
            );
        }
        for (explicit, claimed) in [
            (json!(account), json!(other)),
            (json!("bad-id"), json!(account)),
            (json!(account), json!("bad-id")),
            (Value::Null, Value::Null),
            (
                json!("00000000-0000-0000-0000-000000000000"),
                json!(account),
            ),
            (json!(123), json!(account)),
        ] {
            assert_eq!(codex_billing_account(&document(explicit, claimed)), None);
        }
        let mut mixed = document(json!(account), json!(account));
        let claims = json!({"https://api.openai.com/auth":{"chatgpt_account_id":other}});
        mixed["tokens"]["access_token"] = json!(format!(
            "header.{}.signature",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())
        ));
        assert_eq!(codex_billing_account(&mixed), None);
        mixed["tokens"]["id_token"] = Value::Null;
        mixed["tokens"]["account_id"] = Value::Null;
        assert_eq!(codex_billing_account(&mixed).as_deref(), Some(other));
    }

    #[test]
    fn a_date_requires_a_current_matching_paid_confirmation() {
        let term = |age| {
            Some(PlanTerm::Stated {
                ends_at: now() + chrono::Duration::days(2),
                checked_at: Some(now() - age),
            })
        };
        assert!(
            confirmed_term(
                term(chrono::Duration::minutes(5)),
                Some("Plus"),
                Some("Plus"),
                now()
            )
            .is_some()
        );
        assert_eq!(
            confirmed_term(
                term(chrono::Duration::minutes(5)),
                Some("Plus"),
                None,
                now()
            ),
            None
        );
        assert_eq!(
            confirmed_term(
                term(chrono::Duration::minutes(5)),
                None,
                Some("Plus"),
                now()
            ),
            None
        );
        for (stored, live, age) in [
            ("Plus", "Free", chrono::Duration::minutes(1)),
            ("Plus", "Pro 20x", chrono::Duration::minutes(1)),
            ("Plus", "Plus", TERM_RECHECK),
        ] {
            assert_eq!(
                confirmed_term(term(age), Some(stored), Some(live), now()),
                None
            );
        }
        assert_eq!(
            confirmed_term(
                Some(PlanTerm::Stated {
                    ends_at: now(),
                    checked_at: Some(now())
                }),
                Some("Plus"),
                Some("Plus"),
                now()
            ),
            None
        );
    }

    struct ProfileHttp {
        replies: std::sync::Mutex<std::collections::VecDeque<(u16, Value)>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl uc_core::HttpClient for ProfileHttp {
        async fn send(
            &self,
            request: HttpRequest,
        ) -> Result<uc_core::HttpResponse, uc_core::HttpError> {
            assert_eq!(request.url, PROFILE_URL);
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (status, body) = self.replies.lock().unwrap().pop_front().unwrap();
            Ok(uc_core::HttpResponse {
                status,
                headers: std::collections::HashMap::from([("retry-after".into(), "600".into())]),
                body: serde_json::to_vec(&body).unwrap(),
            })
        }
    }

    #[tokio::test]
    async fn plans_downgrade_and_renew_without_relogin_and_back_off_on_failure() {
        let client = std::sync::Arc::new(ProfileHttp { replies: std::sync::Mutex::new([(200, json!({"organization":{"organization_type":"claude_pro", "subscription_created_at":"2026-07-31T00:00:00Z"}})), (429, json!({})), (200, json!({"organization":{"organization_type":"claude_free", "subscription_created_at":"2026-10-02T00:00:00Z"}})), (200, json!({"organization":{"organization_type":"claude_max", "rate_limit_tier":"default_claude_max_5x", "subscription_created_at":"2026-10-01T00:00:00Z"}}))].into()), calls: Default::default() });
        let http: SharedHttpClient = client.clone();
        let cache = ProfileTerm::default();
        let first = cache.get(&http, "fixture", now()).await.unwrap();
        assert_eq!(first.plan.as_deref(), Some("Pro"));
        assert_eq!(first.confirmed_term(None, now()), None);
        assert_eq!(first.confirmed_term(None, now() + PROFILE_RECHECK), None);
        assert_eq!(
            cache
                .get(&http, "fixture", now() + chrono::Duration::minutes(4))
                .await,
            Some(first.clone())
        );
        assert_eq!(
            cache
                .get(&http, "fixture", now() + chrono::Duration::minutes(5))
                .await,
            Some(first.clone())
        );
        assert_eq!(
            cache
                .get(&http, "fixture", now() + chrono::Duration::minutes(14))
                .await,
            Some(first)
        );
        let free = cache
            .get(&http, "fixture", now() + chrono::Duration::minutes(15))
            .await
            .unwrap();
        assert_eq!(free.plan.as_deref(), Some("Free"));
        assert_eq!(
            free.confirmed_term(None, now() + chrono::Duration::minutes(15)),
            None
        );
        let renewed = cache
            .get(&http, "fixture", now() + chrono::Duration::minutes(20))
            .await
            .unwrap();
        assert_eq!(renewed.plan.as_deref(), Some("Max 5x"));
        assert_eq!(
            renewed.confirmed_term(None, now() + chrono::Duration::minutes(20)),
            None
        );
        assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn failed_profile_refreshes_do_not_reconfirm_metadata_and_retry_after_one_minute() {
        let client = std::sync::Arc::new(ProfileHttp {
            replies: std::sync::Mutex::new([
                (500, json!({})),
                (200, json!({"organization":{"organization_type":"claude_pro", "subscription_created_at":"2026-10-01T00:00:00Z"}})),
            ].into()),
            calls: Default::default(),
        });
        let http: SharedHttpClient = client.clone();
        let cache = ProfileTerm::default();
        cache
            .seed(
                "fixture",
                &json!({"organization":{"organization_type":"claude_pro", "subscription_created_at":"2026-07-31T00:00:00Z"}}),
                now(),
            )
            .await;
        for offset in [
            PROFILE_RECHECK,
            PROFILE_RECHECK + chrono::Duration::seconds(30),
        ] {
            let cached = cache.get(&http, "fixture", now() + offset).await.unwrap();
            assert_eq!(cached.checked_at, now());
            assert_eq!(cached.confirmed_term(None, now() + offset), None);
        }
        assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let checked_at = now() + PROFILE_RECHECK + PROFILE_RETRY;
        let renewed = cache.get(&http, "fixture", checked_at).await.unwrap();
        assert_eq!(renewed.checked_at, checked_at);
        assert_eq!(renewed.confirmed_term(None, checked_at), None);
        assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn switching_tokens_never_reuses_another_accounts_plan() {
        let cache = ProfileTerm::default();
        cache
            .seed(
                "first",
                &json!({"organization":{"organization_type":"claude_pro", "subscription_created_at":"2026-07-31T00:00:00Z"}}),
                now(),
            )
            .await;
        let http: SharedHttpClient = std::sync::Arc::new(ProfileHttp {
            replies: std::sync::Mutex::new([(500, json!({}))].into()),
            calls: Default::default(),
        });
        assert_eq!(cache.get(&http, "second", now()).await, None);
    }
}
