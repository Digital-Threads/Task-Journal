//! The decision passport: the provenance a `decision` or `rejection` carries
//! in `meta`, so it can be read later without the conversation it came from.
//!
//! The keys are `meta.why`, `meta.decided_by`, `meta.alternatives`,
//! `meta.grew_from`, `meta.source`, `meta.quote` and `meta.topic`. `refs.*` and `supersedes` are ordinary
//! event fields and are not part of this module.

use crate::event::EventType;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Who made the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DecidedBy {
    User,
    Agent,
    Together,
}

impl std::str::FromStr for DecidedBy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            "together" => Ok(Self::Together),
            other => Err(format!(
                "unknown decided_by `{other}` (expected: user | agent | together)"
            )),
        }
    }
}

/// One option that was weighed; `chosen` marks the one that won.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alternative {
    pub option: String,
    pub chosen: bool,
    pub rationale: String,
}

/// Where in a conversation the entry came from: the transcript file and the
/// start and end of the parsed stretch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePlace {
    pub session_id: String,
    pub transcript: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passport {
    pub why: Option<String>,
    pub decided_by: Option<DecidedBy>,
    pub alternatives: Vec<Alternative>,
    pub grew_from: Option<String>,
    pub source: Option<SourcePlace>,
    /// The user's own words that made the call, on one the user made.
    pub quote: Option<String>,
    /// What the call is about, in one or two words; see [`crate::scope::topic`].
    pub topic: Option<String>,
}

/// A quote keeps this many characters; a longer one is cut and ends in `…`.
pub const QUOTE_CHARS: usize = 300;

/// Parses the `alternatives` argument of the write doors: a JSON array of
/// `{option, chosen, rationale}` objects.
pub fn parse_alternatives(value: &serde_json::Value) -> Result<Vec<Alternative>, String> {
    serde_json::from_value(value.clone())
        .map_err(|e| format!("`alternatives` must be [{{option, chosen, rationale}}, ...]: {e}"))
}

/// Writes the set fields of `p` into `meta`; an empty passport leaves it
/// unchanged. Anything that is not a JSON object is replaced by one first,
/// but only when there is something to write.
pub fn write(meta: &mut serde_json::Value, p: &Passport) {
    let mut fields = serde_json::Map::new();
    if let Some(why) = &p.why {
        fields.insert("why".into(), serde_json::json!(why));
    }
    if let Some(by) = &p.decided_by {
        fields.insert("decided_by".into(), serde_json::json!(by));
    }
    if !p.alternatives.is_empty() {
        fields.insert("alternatives".into(), serde_json::json!(p.alternatives));
    }
    if let Some(grew_from) = &p.grew_from {
        fields.insert("grew_from".into(), serde_json::json!(grew_from));
    }
    if let Some(source) = &p.source {
        fields.insert("source".into(), serde_json::json!(source));
    }
    if let Some(quote) = &p.quote {
        // Masked before the cut: a secret cut in two no longer matches.
        let quote = crate::redact::text(quote);
        let mut kept = quote.chars().take(QUOTE_CHARS).collect::<String>();
        if quote.chars().count() > QUOTE_CHARS {
            kept.push('…');
        }
        fields.insert("quote".into(), serde_json::json!(kept));
    }
    if let Some(topic) = p.topic.as_deref().and_then(crate::scope::topic) {
        fields.insert("topic".into(), serde_json::json!(topic));
    }
    if fields.is_empty() {
        return;
    }

    if !meta.is_object() {
        *meta = serde_json::json!({});
    }
    if let Some(obj) = meta.as_object_mut() {
        obj.extend(fields);
    }
}

/// Reads the passport back out of `meta`. Missing or malformed keys come back
/// as the default for that field.
pub fn read(meta: &serde_json::Value) -> Passport {
    let get = |key: &str| meta.get(key).cloned().unwrap_or(serde_json::Value::Null);

    Passport {
        why: serde_json::from_value(get("why")).unwrap_or_default(),
        decided_by: serde_json::from_value(get("decided_by")).unwrap_or_default(),
        alternatives: serde_json::from_value(get("alternatives")).unwrap_or_default(),
        grew_from: serde_json::from_value(get("grew_from")).unwrap_or_default(),
        source: serde_json::from_value(get("source")).unwrap_or_default(),
        quote: serde_json::from_value(get("quote")).unwrap_or_default(),
        topic: serde_json::from_value(get("topic")).unwrap_or_default(),
    }
}

fn filled(field: &Option<String>) -> bool {
    field.as_deref().is_some_and(|s| !s.trim().is_empty())
}

/// Checks `p` against the rules for `kind`. A `decision` and a `rejection`
/// need `why` and `decided_by`; with `strict` (written by capture, which
/// parses a conversation) they also need `grew_from` and `source`.
/// `alternatives` belong to a `decision` only, on every kind, and `quote` to
/// a decision or rejection the user made; `topic` to a decision or rejection.
/// Other kinds pass.
pub fn check(kind: EventType, p: &Passport, strict: bool) -> Result<(), String> {
    let is_call = matches!(kind, EventType::Decision | EventType::Rejection);
    if filled(&p.quote) && !(is_call && p.decided_by == Some(DecidedBy::User)) {
        return Err(
            "`quote` is only valid on a decision or rejection with `decided_by` user: it holds the user's own words".into(),
        );
    }
    if filled(&p.topic) && !is_call {
        return Err("`topic` is only valid on a decision or rejection".into());
    }
    if kind != EventType::Decision && !p.alternatives.is_empty() {
        let hint = if kind == EventType::Rejection {
            "; for a rejection put the reason in `why`"
        } else {
            ""
        };
        return Err(format!(
            "`alternatives` is only valid on a `decision` (got `{}`){hint}",
            format!("{kind:?}").to_lowercase()
        ));
    }
    if !is_call {
        return Ok(());
    }
    let name = if kind == EventType::Decision {
        "decision"
    } else {
        "rejection"
    };

    if !filled(&p.why) {
        return Err(format!("a {name} needs `why`: why it was decided"));
    }
    if p.decided_by.is_none() {
        return Err(format!(
            "a {name} needs `decided_by`: user, agent or together"
        ));
    }
    if strict {
        if !filled(&p.grew_from) {
            return Err(format!("a {name} from capture needs `grew_from`"));
        }
        if p.source.is_none() {
            return Err(format!("a {name} from capture needs `source`"));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Passport {
        Passport {
            why: Some("it is embedded".into()),
            decided_by: Some(DecidedBy::Together),
            alternatives: vec![
                Alternative {
                    option: "SQLite".into(),
                    chosen: true,
                    rationale: "embedded".into(),
                },
                Alternative {
                    option: "Postgres".into(),
                    chosen: false,
                    rationale: "too heavy".into(),
                },
            ],
            grew_from: Some("the user asked for local storage".into()),
            source: Some(SourcePlace {
                session_id: "s1".into(),
                transcript: "/t/s1.jsonl".into(),
                from: "2026-12-12T10:00:00Z".into(),
                to: "2026-12-12T10:05:00Z".into(),
            }),
            quote: None,
            topic: None,
        }
    }

    fn basic() -> Passport {
        Passport {
            why: Some("because".into()),
            decided_by: Some(DecidedBy::User),
            ..Passport::default()
        }
    }

    #[test]
    fn decision_without_why_is_refused() {
        let no_why = Passport {
            why: None,
            ..basic()
        };
        let err = check(EventType::Decision, &no_why, false).unwrap_err();
        assert!(err.contains("why"), "{err}");

        let blank = Passport {
            why: Some("  ".into()),
            ..basic()
        };
        assert!(check(EventType::Rejection, &blank, false).is_err());

        let no_by = Passport {
            decided_by: None,
            ..basic()
        };
        let err = check(EventType::Decision, &no_by, false).unwrap_err();
        assert!(err.contains("decided_by"), "{err}");

        assert!(check(EventType::Decision, &basic(), false).is_ok());
        assert!(check(EventType::Finding, &Passport::default(), false).is_ok());
    }

    #[test]
    fn rejection_with_alternatives_is_refused() {
        let with_alts = Passport {
            alternatives: full().alternatives,
            ..basic()
        };
        let err = check(EventType::Rejection, &with_alts, false).unwrap_err();
        assert!(err.contains("alternatives"), "{err}");

        assert!(check(EventType::Decision, &with_alts, false).is_ok());
    }

    #[test]
    fn alternatives_on_any_other_kind_are_refused() {
        let with_alts = Passport {
            alternatives: full().alternatives,
            ..Passport::default()
        };

        for kind in [EventType::Finding, EventType::Checkpoint, EventType::Open] {
            let err = check(kind, &with_alts, false).unwrap_err();
            assert!(
                err.contains("alternatives") && err.contains("decision"),
                "{kind:?}: {err}"
            );
        }
        assert!(check(EventType::Finding, &Passport::default(), true).is_ok());
    }

    #[test]
    fn strict_check_needs_grew_from_and_source() {
        let p = basic();
        assert!(check(EventType::Decision, &p, false).is_ok());

        let err = check(EventType::Decision, &p, true).unwrap_err();
        assert!(err.contains("grew_from"), "{err}");

        let with_grew = Passport {
            grew_from: Some("a request".into()),
            ..p
        };
        let err = check(EventType::Decision, &with_grew, true).unwrap_err();
        assert!(err.contains("source"), "{err}");

        assert!(check(EventType::Rejection, &full(), true).is_err());
        let full_no_alts = Passport {
            alternatives: vec![],
            ..full()
        };
        assert!(check(EventType::Rejection, &full_no_alts, true).is_ok());
        assert!(check(EventType::Decision, &full(), true).is_ok());
    }

    #[test]
    fn passport_round_trips_through_meta() {
        let mut meta = serde_json::json!({"session_id": "s1"});
        write(&mut meta, &full());

        assert_eq!(meta["decided_by"], "together");
        assert_eq!(meta["session_id"], "s1", "other meta keys stay");
        assert_eq!(read(&meta), full());
    }

    #[test]
    fn empty_passport_leaves_meta_unchanged() {
        let mut meta = serde_json::json!({"session_id": "s1"});
        write(&mut meta, &Passport::default());
        assert_eq!(meta, serde_json::json!({"session_id": "s1"}));

        assert_eq!(read(&meta), Passport::default());
    }

    #[test]
    fn unknown_decided_by_is_an_error() {
        let parsed: Result<DecidedBy, _> = serde_json::from_str("\"robot\"");
        assert!(parsed.is_err());
        assert!("robot".parse::<DecidedBy>().is_err());
        assert_eq!("together".parse(), Ok(DecidedBy::Together));
    }

    #[test]
    fn alternatives_need_all_three_fields() {
        let ok = serde_json::json!([{"option": "a", "chosen": true, "rationale": "r"}]);
        assert_eq!(parse_alternatives(&ok).unwrap().len(), 1);

        let missing = serde_json::json!([{"option": "a", "chosen": true}]);
        assert!(parse_alternatives(&missing).is_err());
    }

    #[test]
    fn a_topic_is_kept_on_a_decision_and_refused_elsewhere() {
        let p = Passport {
            topic: Some("  Мир  Гарри ".into()),
            ..basic()
        };
        let mut meta = serde_json::json!({});
        write(&mut meta, &p);
        assert_eq!(meta["topic"], "мир гарри");
        assert_eq!(read(&meta).topic.as_deref(), Some("мир гарри"));

        let mut empty = serde_json::json!({});
        write(
            &mut empty,
            &Passport {
                topic: Some("  ".into()),
                ..basic()
            },
        );
        assert!(empty.get("topic").is_none());

        assert!(check(EventType::Decision, &p, false).is_ok());
        assert!(check(EventType::Rejection, &p, false).is_ok());
        let err = check(EventType::Finding, &p, false).unwrap_err();
        assert!(
            err.contains("`topic` is only valid on a decision or rejection"),
            "{err}"
        );
    }

    fn by_user_with(quote: &str) -> Passport {
        Passport {
            decided_by: Some(DecidedBy::User),
            quote: Some(quote.into()),
            ..full()
        }
    }

    #[test]
    fn a_quote_round_trips_through_meta() {
        let mut meta = serde_json::json!({});
        write(&mut meta, &by_user_with("make it one release"));

        assert_eq!(meta["quote"], "make it one release");
        assert_eq!(read(&meta), by_user_with("make it one release"));
    }

    #[test]
    fn a_quote_needs_a_call_the_user_made() {
        assert!(check(EventType::Decision, &by_user_with("yes"), false).is_ok());
        assert!(check(
            EventType::Rejection,
            &Passport {
                alternatives: vec![],
                ..by_user_with("no")
            },
            false
        )
        .is_ok());

        for by in [DecidedBy::Agent, DecidedBy::Together] {
            let p = Passport {
                decided_by: Some(by),
                ..by_user_with("yes")
            };
            let err = check(EventType::Decision, &p, false).unwrap_err();
            assert!(err.contains("quote") && err.contains("user"), "{err}");
        }
        let finding = Passport {
            quote: Some("yes".into()),
            ..Passport::default()
        };
        assert!(check(EventType::Finding, &finding, false).is_err());
    }

    #[test]
    fn a_quote_is_masked_before_it_is_cut() {
        let quote = format!(
            "{} ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "x".repeat(280)
        );
        let mut meta = serde_json::json!({});
        write(&mut meta, &by_user_with(&quote));

        let kept = meta["quote"].as_str().unwrap();
        assert!(!kept.contains("ghp_"), "{kept}");
    }

    #[test]
    fn a_long_quote_is_cut_to_300_chars() {
        let long = "я".repeat(400);
        let mut meta = serde_json::json!({});
        write(&mut meta, &by_user_with(&long));

        let kept = meta["quote"].as_str().unwrap();
        assert_eq!(kept.chars().count(), QUOTE_CHARS + 1);
        assert!(kept.ends_with('…'), "{kept}");
    }
}
