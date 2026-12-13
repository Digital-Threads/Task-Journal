//! Keeps secrets out of the journal. The journal is append-only, so a key
//! written once stays in it for good: every line is masked on its way in
//! (`JsonlWriter`), and an export masks lines written before this rule.

use crate::event::Event;
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

/// What a secret is replaced with.
pub const MASK: &str = "[redacted]";

/// How a rule masks what it matches.
enum Rule {
    /// The whole match is a secret.
    Whole(Regex),
    /// Groups 1 and 2 stay around the secret between them.
    Around(Regex),
    /// Group 1 names a secret and is kept; its value (group 2 in double
    /// quotes, 3 in single quotes, 4 bare) is masked unless it is plain.
    Named(Regex),
}

/// A name that holds a secret: `password`, `DB_PASSWORD`, `SECRET_KEY_BASE`,
/// `apiKey`, `access_token` and the like.
const NAME: &str = r"[A-Za-z0-9_]*(?:password|passwd|passphrase|secret|token|api[_\-]?key|apikey|private[_\-]?key|access[_\-]?key)[A-Za-z0-9_]*";
const FLAG: &str = r"[A-Za-z0-9_\-]*(?:password|passwd|passphrase|secret|token|api[_\-]?key|apikey|private[_\-]?key|access[_\-]?key)[A-Za-z0-9_\-]*";
const VALUE: &str = r#"(?:"([^"\n]+)"|'([^'\n]+)'|([^\s"'`,;<>(){}\[\]]+))"#;

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let re = |p: &str| Regex::new(p).expect("secret pattern");
    let whole = |p: &str| Rule::Whole(re(p));

    vec![
        // A private key, also one cut before its END line.
        whole(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?:.*?-----END [A-Z0-9 ]*PRIVATE KEY-----|[A-Za-z0-9+/=\r\n]*)",
        ),
        whole(r"\bAKIA[0-9A-Z]{16}\b"),
        whole(r"\bgh[pousr]_[A-Za-z0-9]{36,}\b"),
        whole(r"\bgithub_pat_[A-Za-z0-9_]{22,}\b"),
        whole(r"\bglpat-[A-Za-z0-9_\-]{20,}"),
        whole(r"\bxox[abposr]-[A-Za-z0-9\-]{10,}"),
        whole(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}"),
        whole(r"\b[rsp]k_(?:live|test)_[A-Za-z0-9]{16,}\b"),
        whole(r"\bAIza[0-9A-Za-z_\-]{30,}"),
        whole(r"\bnpm_[A-Za-z0-9]{36,}\b"),
        whole(r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}"),
        Rule::Around(re(r"(?i)\b(bearer\s+)[A-Za-z0-9_\-.=~+/]{20,}()")),
        Rule::Around(re(r"(?i)\b(authorization:\s*basic\s+)[A-Za-z0-9+/=]{8,}()")),
        // The password of a URL, with or without a user before it.
        Rule::Around(re(r"\b([a-zA-Z][a-zA-Z0-9+.\-]*://[^\s:/@]*:)[^\s@/]+(@)")),
        Rule::Named(re(&format!(r#"(?i)\b({NAME}["']?\s*[:=]\s*){VALUE}"#))),
        Rule::Named(re(&format!(r"(?i)(--{FLAG}(?:\s+|=)){VALUE}"))),
    ]
});

/// Words code puts after a secret's name in place of a value.
const KEYWORDS: &str = "undefined null nil none true false yes no on off required optional option \
    string str number int integer bool boolean unknown any";

/// A variable that holds a secret rather than the secret: `$GITHUB_TOKEN`,
/// `${db_password}` (one case only, so `$ecretP4ss` is no variable) or a
/// dotted name that starts in lowercase (`process.env.SESSION_SECRET`).
static VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:\$(?:\{?[A-Z_][A-Z0-9_]*\}?|\{?[a-z_][a-z0-9_]*\}?)?|[a-z_][A-Za-z_]*(?:\.[A-Za-z_]+)+)$",
    )
    .expect("variable pattern")
});

/// A name in code's own shapes, with no digits: `SESSION_SECRET`,
/// `secret_key`, `accessToken`. `MyPassword` is none of them.
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Z]+(?:_[A-Z]+)+|[a-z]+(?:_[a-z]+)+|[a-z]+(?:[A-Z][a-z]+)+)$")
        .expect("identifier pattern")
});

/// Whether a part of a name, split at `_` and where a lowercase letter meets
/// an uppercase one, is a secret's word (`key` only after `api`, `private`,
/// `access` or `secret`): `SESSION_SECRET`, `accessToken`, `AWS_ACCESS_KEY`,
/// not `SESSION_TOKENIZER` or `purple_monkey_key`.
fn names_a_secret(name: &str) -> bool {
    const WORDS: [&str; 6] = [
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "apikey",
    ];
    const BEFORE_KEY: [&str; 4] = ["api", "private", "access", "secret"];
    let mut parts = vec![String::new()];
    let mut prev = '_';
    for c in name.chars() {
        if c == '_' || (prev.is_lowercase() && c.is_uppercase()) {
            parts.push(String::new());
        }
        if c != '_' {
            parts
                .last_mut()
                .expect("a part")
                .push(c.to_ascii_lowercase());
        }
        prev = c;
    }

    parts.iter().enumerate().any(|(i, p)| {
        WORDS.contains(&p.as_str())
            || (p == "key" && i > 0 && BEFORE_KEY.contains(&parts[i - 1].as_str()))
    })
}

/// Whether a value after a secret's name is plain, and stays. A secret written
/// once stays in the append-only journal, so a value is masked unless it is
/// clearly none: a keyword or a lowercase word of up to 16 letters (an enum
/// value, prose), a reference, a number of up to 4 digits (a flag, a limit)
/// or a longer one after a name that counts, or a path or URL after a name
/// that holds one. Inside such a URL (`inner`) a path or URL is masked.
fn is_plain(name: &str, value: &str, inner: bool) -> bool {
    let name = name.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| name.contains(w));

    let lower = value.to_lowercase();
    let word = KEYWORDS.split_whitespace().any(|k| k == lower)
        || (value.chars().count() <= 16
            && value
                .chars()
                .all(|c| c.is_alphabetic() && !c.is_uppercase()));
    let reference =
        VARIABLE.is_match(value) || (IDENTIFIER.is_match(value) && names_a_secret(value));
    let number = value.chars().all(|c| c.is_ascii_digit())
        && (value.len() <= 4
            || says(&[
                "tokens", "max", "min", "limit", "count", "size", "len", "ttl", "timeout", "expir",
            ]));
    let place = says(&["file", "path", "dir", "url", "uri", "endpoint", "host"])
        && (["/", "~/", "./", "../"]
            .iter()
            .any(|p| value.starts_with(p))
            || value.contains("://"));

    word || reference || number || (place && !inner)
}

/// `s` with every secret it holds replaced by [`MASK`].
pub fn text(s: &str) -> Cow<'_, str> {
    mask(s, false)
}

/// `s` masked. A value kept for its name is masked once more, as `inner`,
/// for the secrets in it (a URL's `?token=`); a value inside that is kept
/// as it is, so no text can lead the masking any deeper.
fn mask(s: &str, inner: bool) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(s);
    for rule in RULES.iter() {
        let masked = match rule {
            Rule::Whole(re) => re.replace_all(&out, MASK),
            Rule::Around(re) => re.replace_all(&out, format!("${{1}}{MASK}${{2}}").as_str()),
            Rule::Named(re) => re.replace_all(&out, |caps: &regex::Captures<'_>| {
                let (quote, value) = match (caps.get(2), caps.get(3), caps.get(4)) {
                    (Some(v), _, _) => ("\"", v.as_str()),
                    (_, Some(v), _) => ("'", v.as_str()),
                    (_, _, Some(v)) => ("", v.as_str()),
                    _ => return caps[0].to_string(),
                };
                if !is_plain(&caps[1], value, inner) {
                    format!("{}{quote}{MASK}{quote}", &caps[1])
                } else if inner {
                    caps[0].to_string()
                } else {
                    // A URL kept for its name may still hold a secret.
                    format!("{}{quote}{}{quote}", &caps[1], mask(value, true))
                }
            }),
        };
        if let Cow::Owned(masked) = masked {
            out = Cow::Owned(masked);
        }
    }

    out
}

/// A copy of `e` with every string in it masked.
pub fn event(e: &Event) -> Event {
    map_strings(e, |s| text(s).into_owned())
}

/// Masks `e` for an export: its secrets, and the home dir as `~`.
pub fn for_export(e: &mut Event, home: Option<&str>) {
    *e = map_strings(e, |s| {
        let masked = text(s);
        match home {
            Some(home) if !home.is_empty() => tilde(&masked, home),
            _ => masked.into_owned(),
        }
    });
}

/// `e` with `f` applied to every string in it.
fn map_strings(e: &Event, f: impl Fn(&str) -> String) -> Event {
    // Should the event not go through JSON, its text is masked at least.
    let text_only = || Event {
        text: f(&e.text),
        ..e.clone()
    };
    let Ok(mut value) = serde_json::to_value(e) else {
        return text_only();
    };
    walk(&mut value, &f);

    serde_json::from_value(value).unwrap_or_else(|_| text_only())
}

fn walk(value: &mut serde_json::Value, f: &impl Fn(&str) -> String) {
    match value {
        serde_json::Value::String(s) => *s = f(s),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| walk(v, f)),
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| walk(v, f)),
        _ => {}
    }
}

/// `s` with `home` written as `~` where it starts a path: nothing that
/// could belong to a path comes before it, and nothing that could go on its
/// last folder's name comes after. A home of `/` alone is left as it is.
fn tilde(s: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() {
        return s.to_string();
    }
    let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut out = String::with_capacity(s.len());
    let mut rest = s;

    while let Some(at) = rest.find(home) {
        out.push_str(&rest[..at]);
        let after = &rest[at + home.len()..];
        // Slashes alone before it (`file:///home/me`) are no folder above it.
        let before = out.trim_end_matches('/').chars().last();
        let starts = before.is_none_or(|c| !(name(c) || c == '\\'));
        // A dot ends the path when no name goes on after it (a sentence's end).
        let mut next = after.chars();
        let ends = match next.next() {
            Some('.') => !next.next().is_some_and(name),
            c => !c.is_some_and(name),
        };

        out.push_str(if starts && ends { "~" } else { home });
        rest = after;
    }
    out.push_str(rest);

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Author, EventType, Source};

    #[test]
    fn known_tokens_are_redacted() {
        let tokens = [
            "AKIAIOSFODNN7EXAMPLE",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "github_pat_11ABCDEFG0123456789_abcdefghijklmnop",
            "glpat-abcdefghij0123456789",
            "xoxb-1234567890-abcdefghij",
            "sk-ant-api03-abcdefghijklmnopqrstuvwxyz",
            "sk-proj-abcdefghijklmnopqrstuvwxyz012345",
            "sk_live_abcdefghijklmnop0123",
            "AIzaSyA-abcdefghijklmnopqrstuvwxyz012345",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
            "npm_abcdefghijklmnopqrstuvwxyz0123456789",
        ];
        for token in tokens {
            let line = format!("the key {token} was leaked");
            let masked = text(&line);
            assert_eq!(masked, format!("the key {MASK} was leaked"), "{token}");
        }
    }

    #[test]
    fn a_bearer_token_keeps_the_word() {
        assert_eq!(
            text("Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123"),
            format!("Authorization: Bearer {MASK}")
        );
    }

    #[test]
    fn a_password_in_a_url_keeps_the_user() {
        assert_eq!(
            text("connect to postgres://app:s3cretPass@db.local:5432/main"),
            format!("connect to postgres://app:{MASK}@db.local:5432/main")
        );
    }

    #[test]
    fn named_values_are_redacted_and_ordinary_text_is_not() {
        assert_eq!(
            text("set DB_PASSWORD=hunter2hunter2 and api_key: \"abcd1234efgh\""),
            format!("set DB_PASSWORD={MASK} and api_key: \"{MASK}\"")
        );

        let ordinary = [
            "max_tokens: 1000000 and BRIEF_BUDGET=12000",
            "password: обязательное поле",
            "the token is short: token=abc",
            "commit 6223417 and 4671470a9c1b2d3e4f5a6b7c8d9e0f1a2b3c4d5e",
            "task tj-dnwfge3ktd, event 01M9R0G99PM4W45PAGDEMN9EYA",
            "/home/user/www/project/crates/tj-core/src/redact.rs",
            "skip-the-line and sk-short",
        ];
        for s in ordinary {
            assert_eq!(text(s), s);
        }
    }

    #[test]
    fn secrets_in_common_shapes_are_redacted() {
        let cases = [
            (
                r#"{"password": "hunter2hunter2"}"#,
                format!(r#"{{"password": "{MASK}"}}"#),
            ),
            ("SECRET_KEY=Zx9fQ2mPq7", format!("SECRET_KEY={MASK}")),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG",
                format!("AWS_SECRET_ACCESS_KEY={MASK}"),
            ),
            (
                "SECRET_KEY_BASE: 9f8e7d6c5b4a3f2e",
                format!("SECRET_KEY_BASE: {MASK}"),
            ),
            (
                "redis://:s3cretPass@cache:6379",
                format!("redis://:{MASK}@cache:6379"),
            ),
            (
                "mysql --password hunter2hunter2 -u app",
                format!("mysql --password {MASK} -u app"),
            ),
            (
                "Authorization: Basic dXNlcjpwYXNzd29yZA==",
                format!("Authorization: Basic {MASK}"),
            ),
            ("DB_PASSWORD=ab:cd3fgh9", format!("DB_PASSWORD={MASK}")),
            ("token: 'p4ss-w0rd-99'", format!("token: '{MASK}'")),
            // Digits, letters alone or a leading `/` are a secret too.
            ("password=12345678", format!("password={MASK}")),
            ("password: hunter2", format!("password: {MASK}")),
            ("password: CorrectHorse", format!("password: {MASK}")),
            (
                "passphrase=correcthorsebatterystaple",
                format!("passphrase={MASK}"),
            ),
            ("secret: /9j/4AAQSkZJRgABAQ", format!("secret: {MASK}")),
            ("token: MySecret2024", format!("token: {MASK}")),
            // A `$` or a secret's word does not make a reference of a secret.
            ("password=$ecretP4ss", format!("password={MASK}")),
            ("password: MyPassword", format!("password: {MASK}")),
            ("secret=Hello.World", format!("secret={MASK}")),
            ("secret: TOKEN_8F3K2_9X7Q", format!("secret: {MASK}")),
            ("token: SUPER_TOKENIZED_PASS", format!("token: {MASK}")),
            ("password: purple_monkey_key", format!("password: {MASK}")),
            ("secret: MONKEY_SECRETS", format!("secret: {MASK}")),
            // A URL kept for its name still loses the secret in it.
            (
                "token_url=https://auth.example.com/cb?token=abc123def456",
                format!("token_url=https://auth.example.com/cb?token={MASK}"),
            ),
            (
                "token_url=https://a.example/?token_url=https://b.example/?token=abc123",
                format!("token_url=https://a.example/?token_url={MASK}"),
            ),
        ];
        for (input, masked) in cases {
            assert_eq!(text(input), masked, "{input}");
        }
    }

    #[test]
    fn code_that_names_a_secret_is_left_alone() {
        let code = [
            r#"token="undefined""#,
            r#"token: "session.vacancy""#,
            r#"token:"stage.id""#,
            r#"paytoken = "incoming""#,
            r#"proxyAuthToken = "settings""#,
            "privateKey='secret_key'",
            "csrf_token: required",
            "Password: optional",
            "accessToken: Optional<String>",
            "secret: process.env.SESSION_SECRET",
            "max_tokens: 100000000",
            "password_min_length: 12",
            "SECRET_FILE=/run/secrets/db",
            "TOKEN_PER_IP_PER_HOUR=1000 and TOKEN_PILOT_BYPASS=1",
            "hasToken: True",
            "token: $GITHUB_TOKEN",
            r#"password: "${DB_PASSWORD}""#,
            "token: accessToken",
            "secret: SESSION_SECRET",
            "api_key: AWS_ACCESS_KEY",
            "Basic understanding of the flow",
        ];
        for s in code {
            assert_eq!(text(s), s);
        }
    }

    #[test]
    fn a_value_nested_in_itself_is_masked_without_a_deep_descent() {
        let nested = format!("{}x", "token_url=https://".repeat(50_000));
        assert!(text(&nested).starts_with("token_url=https://token_url="));
    }

    #[test]
    fn a_private_key_cut_before_its_end_is_redacted() {
        let cut = "key:\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAA\nBG5vbmUA";
        assert_eq!(text(cut), format!("key:\n{MASK}"));
    }

    #[test]
    fn a_pem_private_key_is_redacted() {
        let key = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nIBAAK\n-----END RSA PRIVATE KEY-----\nafter";
        assert_eq!(text(key), format!("before\n{MASK}\nafter"));
    }

    fn sample(text: &str) -> Event {
        let mut e = Event::new(
            "tj-1",
            EventType::Decision,
            Author::Agent,
            Source::Capture,
            text.into(),
        );
        e.meta = serde_json::json!({
            "why": "the old key ghp_abcdefghijklmnopqrstuvwxyz0123456789 leaked",
            "alternatives": [{"option": "keep password=hunter2hunter2", "chosen": false, "rationale": "r"}],
            "source": {"transcript": "/home/user/.claude/x.jsonl"}
        });
        e.refs.files = vec!["/home/user/www/p/src/a.rs".into()];
        e
    }

    #[test]
    fn every_string_of_an_event_is_masked() {
        let e = event(&sample("use AKIAIOSFODNN7EXAMPLE"));

        assert_eq!(e.text, format!("use {MASK}"));
        assert_eq!(e.meta["why"], format!("the old key {MASK} leaked").as_str());
        assert_eq!(
            e.meta["alternatives"][0]["option"],
            format!("keep password={MASK}").as_str()
        );
        assert_eq!(e.refs.files, ["/home/user/www/p/src/a.rs"]);
    }

    #[test]
    fn an_export_masks_secrets_and_the_home_dir() {
        let mut e = sample("see /home/user/www/p/src/a.rs and AKIAIOSFODNN7EXAMPLE");
        for_export(&mut e, Some("/home/user"));

        assert_eq!(e.text, format!("see ~/www/p/src/a.rs and {MASK}"));
        assert_eq!(e.refs.files, ["~/www/p/src/a.rs"]);
        assert_eq!(e.meta["source"]["transcript"], "~/.claude/x.jsonl");
    }

    #[test]
    fn a_home_dir_is_replaced_only_where_a_path_starts() {
        let mut e = sample("/srv/backup/home/user/x and \"/home/user/y\" and file:///home/user/z");
        for_export(&mut e, Some("/home/user/"));
        assert_eq!(e.text, "/srv/backup/home/user/x and \"~/y\" and file://~/z");

        let mut root = sample("/etc/hosts and /");
        for_export(&mut root, Some("/"));
        assert_eq!(root.text, "/etc/hosts and /");
    }

    #[test]
    fn a_home_dir_is_replaced_only_as_a_whole_path_segment() {
        let mut e = sample("/home/username/x and /home/user, /home/user.bak or /home/user.");
        for_export(&mut e, Some("/home/user"));

        assert_eq!(e.text, "/home/username/x and ~, /home/user.bak or ~.");
    }
}
