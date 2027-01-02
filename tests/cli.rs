//! Runs the built binary against a tiny webhook server on 127.0.0.1.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::{self, JoinHandle};

fn workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("relaykit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn relaykit(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_relaykit"))
        .current_dir(dir)
        .args(args)
        .envs(env.iter().copied())
        .env("NO_PROXY", "127.0.0.1,localhost")
        .output()
        .unwrap()
}

fn add(dir: &Path, destination: &str) -> Output {
    relaykit(
        dir,
        &[
            "add-route",
            "--signal",
            "deploy",
            "--destination",
            destination,
        ],
        &[],
    )
}

/// Answers one request per status line, and returns the request bodies.
fn server(statuses: &'static [&'static str]) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/hooks/SECRET-TOKEN",
        listener.local_addr().unwrap()
    );
    let handle = thread::spawn(move || {
        statuses
            .iter()
            .map(|status| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                let body = loop {
                    let n = stream.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .filter_map(|l| l.split_once(':'))
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                        .map_or(0, |(_, v)| v.trim().parse::<usize>().unwrap());
                    if body.len() >= length || n == 0 {
                        break body.to_string();
                    }
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nretry-after: 0\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                stream.write_all(reply.as_bytes()).unwrap();
                body
            })
            .collect()
    });
    (url, handle)
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap()
}

const SEND: [&str; 6] = [
    "dispatch",
    "--signal",
    "deploy",
    "--field",
    "version=1.4",
    "--send",
];

#[test]
fn sends_to_discord_and_skips_plain_labels() {
    let dir = workspace("discord");
    let (url, server) = server(&["204 No Content"]);
    add(&dir, "discord:HOOK");
    add(&dir, "#just-a-label");

    let output = relaykit(&dir, &SEND, &[("HOOK", &url)]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("sent: discord:HOOK (HTTP 204)"));
    assert!(text(&output).contains("skipped: #just-a-label"));
    let body = json(&server.join().unwrap()[0]);
    assert_eq!(body["content"], "deploy\nversion: 1.4");
}

#[test]
fn retries_once_when_rate_limited() {
    let dir = workspace("retry");
    let (url, server) = server(&["429 Too Many Requests", "200 OK"]);
    add(&dir, "webhook:HOOK");

    let output = relaykit(&dir, &SEND, &[("HOOK", &url)]);
    assert!(output.status.success(), "{}", text(&output));
    let bodies = server.join().unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!(json(&bodies[1])["signal"], "deploy");
}

#[test]
fn a_failure_exits_non_zero_without_printing_the_url() {
    let dir = workspace("fail");
    let (url, _server) = server(&["500 Internal Server Error"]);
    add(&dir, "slack:HOOK");
    add(&dir, "slack:UNSET_HOOK");

    let output = relaykit(&dir, &SEND, &[("HOOK", &url)]);
    assert!(!output.status.success());
    let all = text(&output) + &String::from_utf8_lossy(&output.stderr);
    assert!(all.contains("HTTP 500") && all.contains("UNSET_HOOK is not set"));
    assert!(!all.contains("SECRET-TOKEN"));
}

#[test]
fn refuses_raw_urls_and_removes_routes() {
    let dir = workspace("remove");
    assert!(!add(&dir, "https://discord.com/api/webhooks/1/abc")
        .status
        .success());
    assert!(add(&dir, "discord:HOOK").status.success());

    let remove = [
        "remove-route",
        "--signal",
        "DEPLOY",
        "--destination",
        "discord:HOOK",
    ];
    assert!(relaykit(&dir, &remove, &[]).status.success());
    assert!(!relaykit(&dir, &remove, &[]).status.success());
    assert!(text(&relaykit(&dir, &["routes"], &[])).contains("No routes configured"));
}

#[test]
fn the_same_route_is_not_added_twice() {
    let dir = std::env::temp_dir().join(format!("relaykit-dup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let add = |signal: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_relaykit"))
            .current_dir(&dir)
            .args(["add-route", "--signal", signal, "--destination", "audit"])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(add("deploy"));
    assert!(!add("Deploy"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_missing_last_newline_does_not_break_the_file() {
    let dir = workspace("newline");
    std::fs::write(
        dir.join("relaykit.jsonl"),
        r##"{"signal":"deploy","destination":"#a","priority":0}"##,
    )
    .unwrap();
    assert!(add(&dir, "#b").status.success());
    assert!(relaykit(&dir, &["routes"], &[]).status.success());
}

#[test]
fn a_repeated_field_is_an_error() {
    let dir = workspace("twice");
    let out = relaykit(
        &dir,
        &[
            "dispatch", "--signal", "deploy", "--field", "a=1", "--field", "A=2",
        ],
        &[],
    );
    assert!(!out.status.success());
}

#[test]
fn routes_can_live_in_another_file() {
    let dir = workspace("routes-option");
    let env = [("RELAYKIT_ROUTES", "prod.jsonl")];
    let args = ["add-route", "--signal", "deploy", "--destination", "#ops"];
    assert!(relaykit(&dir, &args, &env).status.success());
    assert!(dir.join("prod.jsonl").exists() && !dir.join("relaykit.jsonl").exists());
    let listed = relaykit(&dir, &["routes", "--routes", "prod.jsonl"], &[]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("#ops"));
}

#[test]
fn check_reports_unset_variables_before_anything_is_sent() {
    let dir = workspace("check");
    assert!(add(&dir, "slack:RELAY_CHECK_URL").status.success());
    let bad = relaykit(&dir, &["check"], &[]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stdout).contains("RELAY_CHECK_URL"));
    let good = relaykit(
        &dir,
        &["check"],
        &[("RELAY_CHECK_URL", "http://127.0.0.1:9/x")],
    );
    assert!(good.status.success());
}

#[test]
fn check_counts_an_empty_variable_as_missing() {
    let dir = workspace("check-empty");
    assert!(add(&dir, "slack:RELAY_EMPTY_URL").status.success());
    assert!(!relaykit(&dir, &["check"], &[("RELAY_EMPTY_URL", "")])
        .status
        .success());
}

#[test]
fn a_byte_order_mark_does_not_break_the_file() {
    let dir = workspace("bom");
    std::fs::write(
        dir.join("relaykit.jsonl"),
        "\u{feff}{\"signal\":\"deploy\",\"destination\":\"audit\",\"priority\":0}\n",
    )
    .unwrap();
    let listed = relaykit(&dir, &["routes"], &[]);
    assert!(listed.status.success());
    assert!(text(&listed).contains("audit"));
}

#[test]
fn a_star_route_hears_every_signal_once() {
    let dir = workspace("star");
    for (signal, destination) in [("*", "audit"), ("deploy", "audit"), ("deploy", "ops")] {
        let args = [
            "add-route",
            "--signal",
            signal,
            "--destination",
            destination,
        ];
        assert!(relaykit(&dir, &args, &[]).status.success());
    }
    let deploy = relaykit(&dir, &["dispatch", "--signal", "deploy"], &[]);
    assert_eq!(text(&deploy), "Signal: deploy\nRoute: audit\nRoute: ops\n");
    let other = relaykit(&dir, &["dispatch", "--signal", "backup"], &[]);
    assert_eq!(text(&other), "Signal: backup\nRoute: audit\n");
}

#[test]
fn a_destination_that_would_never_be_sent_is_refused() {
    let dir = workspace("misspelled");
    for wrong in [
        "Discord:HOOK",
        "slack: HOOK",
        "webhook:$HOOK",
        "discord :HOOK",
    ] {
        assert!(!add(&dir, wrong).status.success(), "{wrong}");
    }
    assert!(add(&dir, "#ops: discord").status.success());
}

#[test]
fn an_empty_signal_name_reaches_nobody() {
    let dir = workspace("empty-signal");
    let args = ["add-route", "--signal", "*", "--destination", "audit"];
    assert!(relaykit(&dir, &args, &[]).status.success());
    let out = relaykit(&dir, &["dispatch", "--signal", " "], &[]);
    assert!(!out.status.success());
    assert!(text(&out).is_empty());
}

#[test]
fn a_url_with_a_stray_line_end_still_works() {
    let dir = workspace("crlf");
    let (url, server) = server(&["204 No Content"]);
    assert!(add(&dir, "webhook:HOOK").status.success());
    let padded = format!(" {url}\r\n");
    let output = relaykit(&dir, &SEND, &[("HOOK", &padded)]);
    assert!(output.status.success(), "{}", text(&output));
    server.join().unwrap();
}

#[test]
fn check_reports_a_value_that_is_not_an_https_url() {
    let dir = workspace("check-url");
    assert!(add(&dir, "slack:HOOK").status.success());
    let out = relaykit(&dir, &["check"], &[("HOOK", "hooks.slack.com/SECRET")]);
    assert!(!out.status.success());
    assert!(text(&out).contains("HOOK is not an https URL"));
    assert!(!text(&out).contains("SECRET"));
}

#[test]
fn a_named_routes_file_that_is_missing_is_an_error() {
    let dir = workspace("missing-named");
    for args in [
        &["check"][..],
        &["routes"],
        &["dispatch", "--signal", "deploy"],
    ] {
        let mut args = args.to_vec();
        args.extend(["--routes", "typo.jsonl"]);
        let out = relaykit(&dir, &args, &[]);
        assert!(!out.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("typo.jsonl"));
    }
    // The default file may simply not have been created yet.
    assert!(relaykit(&dir, &["check"], &[]).status.success());
}

#[test]
fn an_empty_routes_variable_means_the_default_file() {
    let dir = workspace("empty-routes-var");
    let env = [("RELAYKIT_ROUTES", "")];
    let args = ["add-route", "--signal", "deploy", "--destination", "audit"];
    assert!(relaykit(&dir, &args, &env).status.success());
    assert!(dir.join("relaykit.jsonl").exists());
    assert!(text(&relaykit(&dir, &["routes"], &env)).contains("audit"));
}

#[test]
fn an_empty_message_is_left_out_of_the_result() {
    let dir = workspace("message");
    assert!(add(&dir, "audit").status.success());
    let run = |message: &str| {
        let args = [
            "--json",
            "dispatch",
            "--signal",
            "deploy",
            "--message",
            message,
        ];
        text(&relaykit(&dir, &args, &[]))
    };
    assert!(run(" Version 1.4 is live ").contains("\"message\": \"Version 1.4 is live\""));
    assert!(!run("  ").contains("\"message\""));
}

#[cfg(unix)]
#[test]
fn removing_a_route_keeps_a_linked_file_linked_and_private() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = workspace("linked");
    let shared = dir.join("shared.jsonl");
    add(&dir, "#audit");
    std::fs::rename(dir.join("relaykit.jsonl"), &shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&shared, dir.join("relaykit.jsonl")).unwrap();

    let out = relaykit(
        &dir,
        &[
            "remove-route",
            "--signal",
            "deploy",
            "--destination",
            "#audit",
        ],
        &[],
    );

    assert!(out.status.success());
    let link = std::fs::symlink_metadata(dir.join("relaykit.jsonl")).unwrap();
    assert!(link.file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "");
    let mode = std::fs::metadata(&shared).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn routes_changed_at_the_same_time_are_all_kept_or_removed() {
    let dir = workspace("together");
    let change = |command: &'static str| {
        let children: Vec<_> = (0..40)
            .map(|i| {
                Command::new(env!("CARGO_BIN_EXE_relaykit"))
                    .current_dir(&dir)
                    .args([command, "--signal", "deploy", "--destination"])
                    .arg(format!("#team-{i}"))
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut child in children {
            assert!(child.wait().unwrap().success(), "{command}");
        }
        std::fs::read_to_string(dir.join("relaykit.jsonl")).unwrap()
    };
    assert_eq!(change("add-route").lines().count(), 40);
    let listed = relaykit(&dir, &["routes"], &[]);
    assert!(listed.status.success());
    // Without a lock one removal could undo another, on Unix or elsewhere.
    if cfg!(unix) {
        assert_eq!(change("remove-route"), "");
    }
}

#[test]
fn a_message_may_begin_with_a_dash() {
    let dir = workspace("dash");
    let added = relaykit(
        &dir,
        &[
            "add-route",
            "--signal",
            "deploy",
            "--destination",
            "#a",
            "--priority",
            "-1",
        ],
        &[],
    );
    assert!(added.status.success());
    let out = relaykit(
        &dir,
        &[
            "--json",
            "dispatch",
            "--signal",
            "deploy",
            "--message",
            "- fixed login",
        ],
        &[],
    );
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"- fixed login\""));
}

#[test]
fn an_address_without_https_is_not_saved_as_a_label() {
    let dir = workspace("bare-address");
    for address in [
        "hooks.slack.com/services/T0/B0/SECRET",
        "discord.com/api/webhooks/1/SECRET",
    ] {
        assert!(!add(&dir, address).status.success(), "{address}");
    }
    assert!(!dir.join("relaykit.jsonl").exists());
    for label in ["#ops/on-call", "e.g. the team", "version 1.4/notes"] {
        assert!(add(&dir, label).status.success(), "{label}");
    }
}

#[test]
fn a_message_can_be_piped_in() {
    let dir = workspace("piped");
    let (url, received) = server(&["204 No Content"]);
    assert!(add(&dir, "webhook:HOOK").status.success());
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_relaykit"))
        .args(["dispatch", "--signal", "deploy", "--message", "-", "--send"])
        .current_dir(&dir)
        .env("HOOK", &url)
        .env_remove("RELAYKIT_ROUTES")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"disk 91% full\n/var\n").unwrap();
    assert!(child.wait().unwrap().success());
    let body = received.join().unwrap().remove(0);
    assert_eq!(json(&body)["message"], "disk 91% full\n/var");
}
