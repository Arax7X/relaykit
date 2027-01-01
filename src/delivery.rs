//! Delivering a dispatched signal to Discord, Slack or a JSON webhook.

use serde_json::{json, Value};
use std::{collections::BTreeMap, thread, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Discord,
    Slack,
    Teams,
    Webhook,
}

/// `discord:NAME` means "post to the Discord webhook URL held in $NAME".
/// Routes store the variable name, so webhook URLs never reach the routes file.
pub fn parse_target(destination: &str) -> Option<(Kind, &str)> {
    let (kind, variable) = destination.split_once(':')?;
    let kind = match kind {
        "discord" => Kind::Discord,
        "slack" => Kind::Slack,
        "teams" => Kind::Teams,
        "webhook" => Kind::Webhook,
        _ => return None,
    };
    let valid = !variable.is_empty()
        && variable
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some((kind, variable))
}

pub struct Signal<'a> {
    pub name: &'a str,
    pub timestamp: &'a str,
    pub message: Option<&'a str>,
    pub fields: &'a BTreeMap<String, String>,
}

impl Signal<'_> {
    fn message(&self) -> String {
        let mut text = self.name.to_string();
        if let Some(message) = self.message {
            text.push('\n');
            text.push_str(message);
        }
        for (key, value) in self.fields {
            text.push_str(&format!("\n{key}: {value}"));
        }
        text
    }
}

pub fn payload(kind: Kind, signal: &Signal) -> Value {
    match kind {
        // Discord rejects content over 2000 characters. An empty mention list
        // stops a field value such as "@everyone" from pinging the server.
        Kind::Discord => json!({
            "content": signal.message().chars().take(2000).collect::<String>(),
            "allowed_mentions": { "parse": [] },
        }),
        // Slack reads <...> as links and mentions, so escape it.
        Kind::Slack => json!({
            "text": signal
                .message()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;"),
        }),
        // Teams webhooks take an Adaptive Card.
        Kind::Teams => json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": {
                    "type": "AdaptiveCard",
                    "version": "1.4",
                    "body": [{ "type": "TextBlock", "text": signal.message().replace('\n', "\n\n"), "wrap": true }],
                },
            }],
        }),
        Kind::Webhook => {
            let mut body = json!({
                "signal": signal.name,
                "timestamp": signal.timestamp,
                "fields": signal.fields,
            });
            if let Some(message) = signal.message {
                body["message"] = message.into();
            }
            body
        }
    }
}

/// The webhook URL held in `variable`, or why it cannot be used.
pub fn webhook_url(variable: &str) -> Result<String, String> {
    let url = std::env::var(variable).unwrap_or_default();
    // Secrets read from a file often end in a carriage return or a space.
    let url = url.trim();
    if url.is_empty() {
        Err(format!("{variable} is not set"))
    } else if !is_safe(url) {
        Err(format!("{variable} is not an https URL"))
    } else {
        Ok(url.to_string())
    }
}

fn is_safe(url: &str) -> bool {
    if url.starts_with("https://") {
        return true;
    }
    // Plain http is only for testing against this machine.
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.strip_prefix("[::1]") {
        Some(port) if port.is_empty() || port.starts_with(':') => "::1",
        _ => authority.split(':').next().unwrap_or(""),
    };
    !authority.contains('@') && matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Posts the signal once, and once more if the service says it is rate limiting.
/// Error messages never contain the URL, because a webhook URL is a password.
pub fn deliver(kind: Kind, url: &str, signal: &Signal) -> Result<u16, String> {
    if !is_safe(url) {
        return Err("the webhook URL must use https".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into();
    let body = payload(kind, signal);

    for attempt in 0..2 {
        let mut response = agent
            .post(url)
            .send_json(&body)
            .map_err(|error| error.to_string().replace(url, "<webhook>"))?;
        let mut status = response.status().as_u16();
        // Microsoft Teams connectors can say "too many requests" inside a 200.
        if kind == Kind::Teams
            && status == 200
            && response
                .body_mut()
                .read_to_string()
                .is_ok_and(|text| text.contains("returned HTTP error 429"))
        {
            status = 429;
        }
        if (200..300).contains(&status) {
            return Ok(status);
        }
        if status == 429 && attempt == 0 {
            let wait = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(1.0);
            thread::sleep(Duration::from_secs_f64(wait.clamp(0.0, 10.0)));
            continue;
        }
        return Err(format!("HTTP {status}"));
    }
    Err("HTTP 429".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_kind_and_variable_name() {
        assert_eq!(
            parse_target("discord:ALERTS_URL"),
            Some((Kind::Discord, "ALERTS_URL"))
        );
        assert_eq!(parse_target("#alerts"), None);
        assert_eq!(parse_target("discord:https://x"), None);
    }

    #[test]
    fn only_https_or_this_machine() {
        assert!(is_safe("https://discord.com/api/webhooks/1/x"));
        assert!(is_safe("http://127.0.0.1:9000/x"));
        assert!(!is_safe("http://example.com/x"));
        assert!(is_safe("http://[::1]:9000/x"));
        assert!(!is_safe("http://[::1].example.com/x"));
        assert!(!is_safe("http://localhost@example.com/x"));
        assert!(!is_safe("http://127.0.0.1.example.com/x"));
    }

    #[test]
    fn a_message_is_sent_and_cannot_mention_either() {
        let fields = BTreeMap::from([("version".to_string(), "1.4".to_string())]);
        let signal = Signal {
            name: "deploy",
            timestamp: "t",
            message: Some("Live now <!here>"),
            fields: &fields,
        };
        assert_eq!(
            payload(Kind::Discord, &signal)["content"],
            "deploy\nLive now <!here>\nversion: 1.4"
        );
        assert_eq!(
            payload(Kind::Slack, &signal)["text"],
            "deploy\nLive now &lt;!here&gt;\nversion: 1.4"
        );
        assert_eq!(
            payload(Kind::Webhook, &signal)["message"],
            "Live now <!here>"
        );
    }

    #[test]
    fn chat_payloads_cannot_ping_or_inject() {
        let fields = BTreeMap::from([("note".to_string(), "@everyone <!channel>".to_string())]);
        let signal = Signal {
            name: "alert",
            timestamp: "t",
            message: None,
            fields: &fields,
        };
        assert_eq!(
            payload(Kind::Discord, &signal)["allowed_mentions"]["parse"],
            json!([])
        );
        assert!(payload(Kind::Slack, &signal)["text"]
            .as_str()
            .unwrap()
            .contains("&lt;!channel&gt;"));
    }
}

#[cfg(test)]
mod teams {
    use super::*;

    #[test]
    fn a_teams_route_sends_a_card() {
        let (kind, variable) = parse_target("teams:TEAM_HOOK").unwrap();
        assert_eq!((kind, variable), (Kind::Teams, "TEAM_HOOK"));
        let fields = BTreeMap::from([("status".to_string(), "ok".to_string())]);
        let signal = Signal {
            name: "deploy",
            timestamp: "2026-01-01T00:00:00Z",
            message: None,
            fields: &fields,
        };
        let card = payload(kind, &signal);
        assert_eq!(
            card["attachments"][0]["content"]["body"][0]["text"],
            "deploy\n\nstatus: ok"
        );
    }
}

#[cfg(test)]
mod teams_throttle {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn a_429_inside_a_200_is_not_a_delivery() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let text = "Webhook message delivery failed with error: Microsoft Teams endpoint returned HTTP error 429";
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                // The whole request, so that closing does not cut the reply off.
                let (mut request, mut part) = (Vec::new(), [0u8; 4096]);
                while !request.ends_with(b"}") {
                    let count = stream.read(&mut part).unwrap();
                    assert!(count > 0, "the request ended early");
                    request.extend_from_slice(&part[..count]);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nretry-after: 0\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
        });
        let fields = BTreeMap::new();
        let signal = Signal {
            name: "deploy",
            timestamp: "t",
            message: None,
            fields: &fields,
        };
        let sent = deliver(Kind::Teams, &url, &signal);
        server.join().unwrap();
        assert_eq!(sent, Err("HTTP 429".into()));
    }
}
