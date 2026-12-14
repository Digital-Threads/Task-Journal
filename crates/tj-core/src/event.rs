use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    Open,
    Finding,
    Evidence,
    Decision,
    Rejection,
    Constraint,
    Correction,
    /// Where the work stopped and the next step (`meta.next`).
    Checkpoint,
    Reopen,
    Supersede,
    Close,
    Redirect,
    Rename,
    /// Changes task metadata after creation: `meta.goal` replaces the goal.
    /// Not reasoning — kept out of packs, search and recall. Written by the
    /// `goal` command, never accepted as a user event type.
    Amend,
}

impl EventType {
    pub const ALL: &'static [Self] = &[
        Self::Open,
        Self::Finding,
        Self::Evidence,
        Self::Decision,
        Self::Rejection,
        Self::Constraint,
        Self::Correction,
        Self::Checkpoint,
        Self::Reopen,
        Self::Supersede,
        Self::Close,
        Self::Redirect,
        Self::Rename,
        Self::Amend,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    User,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Chat,
    Cli,
    /// Written by the mod's capture of a conversation segment.
    Capture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStrength {
    Weak,
    Medium,
    Strong,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Refs {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    pub event_id: String,
    pub schema_version: String,
    pub task_id: String,
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub timestamp: String,
    pub author: Author,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_strength: Option<EvidenceStrength>,
    pub text: String,
    #[serde(default)]
    pub refs: Refs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrects: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// A new event id: a ULID that sorts after every id this process made before,
/// so the events of one capture, made in one millisecond, keep their order
/// (the brief lists by time, then by id).
fn next_id() -> ulid::Ulid {
    static IDS: std::sync::Mutex<ulid::Generator> = std::sync::Mutex::new(ulid::Generator::new());

    match IDS.lock().ok().and_then(|mut ids| ids.generate().ok()) {
        Some(id) => id,
        // A poisoned lock, or a millisecond's ids used up: a plain new id
        // (not `Ulid::default()`, which is the nil id).
        None => ulid::Ulid::new(),
    }
}

impl Event {
    pub fn new(
        task_id: impl Into<String>,
        event_type: EventType,
        author: Author,
        source: Source,
        text: String,
    ) -> Self {
        Event {
            event_id: next_id().to_string(),
            schema_version: crate::SCHEMA_VERSION.to_string(),
            task_id: task_id.into(),
            event_type,
            timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            author,
            source,
            confidence: None,
            evidence_strength: None,
            text,
            refs: Refs::default(),
            corrects: None,
            supersedes: None,
            meta: serde_json::json!({}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_made_one_after_another_sort_in_that_order() {
        let ids: Vec<String> = (0..50)
            .map(|i| {
                Event::new(
                    "tj-t",
                    EventType::Finding,
                    Author::Agent,
                    Source::Capture,
                    format!("e{i}"),
                )
                .event_id
            })
            .collect();

        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn event_type_serializes_to_snake_case() {
        let t = EventType::Decision;
        let s = serde_json::to_string(&t).unwrap();
        assert_eq!(s, "\"decision\"");
    }

    #[test]
    fn event_type_round_trip_all_variants() {
        for ty in EventType::ALL {
            let s = serde_json::to_string(&ty).unwrap();
            let back: EventType = serde_json::from_str(&s).unwrap();
            assert_eq!(*ty, back);
        }
    }

    #[test]
    fn event_round_trips_with_prs_and_checkpoint() {
        let mut e = Event::new(
            "tj-1",
            EventType::Checkpoint,
            Author::Agent,
            Source::Capture,
            "Stopped after the schema; next: the CLI callers.".into(),
        );
        e.refs.prs = vec!["https://github.com/o/r/pull/1".into()];

        let line = serde_json::to_string(&e).unwrap();
        assert!(line.contains(r#""type":"checkpoint""#), "{line}");
        assert!(line.contains(r#""schema_version":"2.0""#), "{line}");
        assert!(line.contains(r#""source":"capture""#), "{line}");
        assert!(
            line.contains(r#""prs":["https://github.com/o/r/pull/1"]"#),
            "{line}"
        );
        assert!(!line.contains(r#""status""#), "{line}");

        let back: Event = serde_json::from_str(&line).unwrap();
        assert_eq!(back, e);

        // Refs written before `prs` existed still read.
        let refs: Refs = serde_json::from_str(r#"{"commits":["a3f2dd"]}"#).unwrap();
        assert!(refs.prs.is_empty());
    }

    #[test]
    fn author_source_strength_serialize_snake_case() {
        assert_eq!(serde_json::to_string(&Author::Agent).unwrap(), "\"agent\"");
        assert_eq!(
            serde_json::to_string(&Source::Capture).unwrap(),
            "\"capture\""
        );
        assert_eq!(
            serde_json::to_string(&EvidenceStrength::Strong).unwrap(),
            "\"strong\""
        );
    }

    #[test]
    fn writers_dropped_from_the_2_0_model_do_not_parse() {
        assert!(serde_json::from_str::<Author>("\"classifier\"").is_err());
        assert!(serde_json::from_str::<Source>("\"hook\"").is_err());
        assert!(serde_json::from_str::<EventType>("\"hypothesis\"").is_err());
    }

    #[test]
    fn event_new_assigns_ulid_and_now() {
        let a = Event::new(
            "tj-1",
            EventType::Open,
            Author::User,
            Source::Cli,
            "first".into(),
        );
        let b = Event::new(
            "tj-1",
            EventType::Open,
            Author::User,
            Source::Cli,
            "second".into(),
        );
        assert_ne!(a.event_id, b.event_id);
        assert_eq!(a.event_id.len(), 26);
        // ULID = 48-bit timestamp (10 base32 chars) + 80-bit random (16 base32 chars).
        // Random portion is independent per call, so only the timestamp prefix is monotonic.
        assert!(
            a.event_id[..10] <= b.event_id[..10],
            "ULID timestamp prefix must be monotonic"
        );
        assert_eq!(a.schema_version, "2.0");
        chrono::DateTime::parse_from_rfc3339(&a.timestamp).expect("RFC3339");
    }

    #[test]
    fn event_round_trip_all_fields() {
        let e = Event {
            event_id: "01HZX5K8000000000000000000".to_string(),
            schema_version: "2.0".to_string(),
            task_id: "tj-7f3a".to_string(),
            event_type: EventType::Decision,
            timestamp: "2026-05-14T12:00:00+04:00".to_string(),
            author: Author::Agent,
            source: Source::Chat,
            confidence: Some(0.92),
            evidence_strength: Some(EvidenceStrength::Strong),
            text: "Adopt Rust + rmcp.".to_string(),
            refs: Refs {
                commits: vec!["a3f2dd".into()],
                files: vec!["Cargo.toml".into()],
                events: vec![],
                prs: vec![],
            },
            corrects: None,
            supersedes: None,
            meta: serde_json::json!({}),
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: Event = serde_json::from_str(&s).unwrap();
        assert_eq!(e.event_id, back.event_id);
        assert_eq!(e.event_type, back.event_type);
        assert_eq!(e.refs.commits, back.refs.commits);
        assert_eq!(e.confidence, back.confidence);
    }
}
