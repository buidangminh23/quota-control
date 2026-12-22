use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveTime, SecondsFormat, TimeZone};
use chrono_tz::America::Los_Angeles;
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Value, json};
use uc_core::HttpRequest;
use url::Url;

use super::{FeedName, FetchFailure, PublicFeeds, StoredFeed, successful_text};

const RSS: &str = "https://clauderesets.com/feed.xml";
const TRACKER: &str = "clauderesets.com";
const MAX_BYTES: usize = 256 * 1024;
const MAX_ITEMS: usize = 100;
const SOURCES: &[&str] = &[
    "x.com",
    "twitter.com",
    "support.claude.com",
    "claude.com",
    "www.anthropic.com",
    "anthropic.com",
];

impl PublicFeeds {
    pub(super) async fn supplement_claude_resets(
        &self,
        catalog: &mut Value,
        stored: &mut StoredFeed,
    ) {
        let mut items = None;
        if stored
            .rss_retry_after
            .is_none_or(|until| (self.clock)() >= until)
        {
            stored.rss_retry_after = None;
            match self.read_claude_rss().await {
                Ok(events) => items = Some(events),
                Err(failure) if failure.asked_to_wait() => {
                    let now = (self.clock)();
                    stored.rss_retry_after = Some(
                        failure
                            .held_until(now)
                            .unwrap_or_else(|| now + FeedName::ClaudeResets.retry()),
                    );
                }
                Err(_) => {}
            }
        }
        let items = items.unwrap_or_else(|| cached_items(stored));
        if let Some(events) = catalog["events"].as_array_mut() {
            append_missing(events, items);
        }
    }

    async fn read_claude_rss(&self) -> Result<Vec<Value>, FetchFailure> {
        let response = self.get(HttpRequest::get(RSS), MAX_BYTES).await?;
        let xml = successful_text(&response, MAX_BYTES)?;
        parse(&xml).ok_or_else(|| "Invalid Claude reset RSS".into())
    }
}

fn cached_items(stored: &StoredFeed) -> Vec<Value> {
    let Some(mut body) = stored
        .body
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return Vec::new();
    };
    let Value::Array(events) = body["events"].take() else {
        return Vec::new();
    };
    events
        .into_iter()
        .filter(|e| e["tracker"] == TRACKER)
        .take(MAX_ITEMS)
        .collect()
}

/// Match against the primary catalog only. One announcement can have several plan-specific items.
fn append_missing(events: &mut Vec<Value>, mut items: Vec<Value>) {
    let ids: HashSet<_> = events.iter().filter_map(|e| e["id"].as_str()).collect();
    let dates: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "reset")
        .filter_map(|e| DateTime::parse_from_rfc3339(e["date"].as_str()?).ok())
        .collect();
    items.retain(|item| {
        let Some(date) = item["date"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        else {
            return false;
        };
        !item["url"]
            .as_str()
            .is_some_and(|url| known_status(url, &ids))
            && !dates
                .iter()
                .any(|other| (date - *other).abs() <= chrono::Duration::hours(12))
    });
    events.append(&mut items);
}

fn known_status(source: &str, ids: &HashSet<&str>) -> bool {
    let Some(url) = allowed(source, &["x.com", "twitter.com"]) else {
        return false;
    };
    let Some((_, tail)) = url.path().split_once("/status/") else {
        return false;
    };
    tail.split('/').next().is_some_and(|id| ids.contains(id))
}

fn allowed(raw: &str, hosts: &[&str]) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && hosts.contains(&url.host_str()?))
    .then_some(url)
}

fn parse(xml: &str) -> Option<Vec<Value>> {
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 8192,
        ..Default::default()
    };
    let doc = Document::parse_with_options(xml, options).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("rss") {
        return None;
    }
    let channel = root.children().find(|n| n.has_tag_name("channel"))?;
    let items: Vec<_> = channel
        .children()
        .filter(|n| n.has_tag_name("item"))
        .take(MAX_ITEMS)
        .map(parse_item)
        .collect::<Option<_>>()?;
    (!items.is_empty()).then_some(items)
}

fn parse_item(item: Node<'_, '_>) -> Option<Value> {
    let field = |name: &str| {
        item.children()
            .find(|n| n.has_tag_name(name))?
            .text()
            .map(str::trim)
    };
    let link = field("link")?;
    let parsed = Url::parse(link).ok()?;
    let slug = parsed
        .path()
        .strip_prefix("/resets/")?
        .trim_end_matches('/');
    if !super::is_cursor(slug) {
        return None;
    }
    let date = DateTime::parse_from_rfc2822(field("pubDate")?)
        .ok()?
        .to_utc();
    let account = field("creator")?
        .strip_prefix('@')?
        .split_whitespace()
        .next()?;
    let (prefix, audience) = field("description")?.rsplit_once("Audience: ")?;
    let (scope, windows) = audience.split_once(". Windows:")?;
    let (note, credit) = match prefix.split_once("Subscriber-redeemed reset credit.") {
        Some((note, details)) => (note, Some(details)),
        None => (prefix, None),
    };
    let note = note.trim();
    if note.is_empty() || scope.trim().is_empty() {
        return None;
    }
    let mut event = json!({
        "id": slug, "date": date.to_rfc3339_opts(SecondsFormat::Secs, true),
        "kind": "reset", "account": account, "scope": scope.trim(), "note": note,
        "verification": "curated", "tracker": TRACKER,
    });
    if let Some(details) = credit {
        event["resetType"] = "banked".into();
        if let Some((_, expiry)) = details.split_once("Stated expiry: ") {
            let day = NaiveDate::parse_from_str(expiry.split_once('.')?.0, "%Y-%m-%d").ok()?;
            event["usableUntil"] = deadline(day, note)?.into();
        }
    }
    let source = windows.rsplit_once("Source: ")?.1.split_whitespace().nth(1);
    if let Some(url) = source
        .and_then(|s| allowed(s, SOURCES))
        .or_else(|| allowed(link, &[TRACKER]))
    {
        event["url"] = url.as_str().into();
    }
    Some(event)
}

/// Only a time attached to the stated date applies. The same note may describe another promotion.
fn deadline(day: NaiveDate, note: &str) -> Option<String> {
    static PACIFIC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b([a-z]+ [0-9]{1,2}, [0-9]{4}) at ([0-9]{1,2}:[0-9]{2})\s*([ap])\.?m\.?\s+PT\b",
        )
        .unwrap()
    });
    let time = PACIFIC
        .captures_iter(note)
        .find_map(|caps| {
            let date = NaiveDate::parse_from_str(&caps[1], "%B %d, %Y").ok()?;
            if date != day {
                return None;
            }
            NaiveTime::parse_from_str(&format!("{} {}M", &caps[2], &caps[3]), "%I:%M %p").ok()
        })
        .or_else(|| NaiveTime::from_hms_opt(23, 59, 0))?;
    let local = Los_Angeles
        .from_local_datetime(&day.and_time(time))
        .latest()?;
    Some(local.to_utc().to_rfc3339_opts(SecondsFormat::Secs, true))
}
