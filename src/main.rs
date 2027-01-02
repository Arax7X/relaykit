mod delivery;

/// `println!`, except that a reader that stops early, as `head` does, ends the
/// program quietly instead of with a panic.
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if let Err(error) = writeln!(std::io::stdout(), $($arg)*) {
            if error.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(141);
            }
            panic!("failed printing to stdout: {error}");
        }
    }};
}

use chrono::{SecondsFormat, Utc};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::ExitCode,
};

const ROUTES_FILE: &str = "relaykit.jsonl";

#[derive(Parser)]
#[command(name = "relaykit")]
#[command(about = "Route signals to Discord, Slack, Teams or webhooks", version)]
struct Cli {
    /// Print results as JSON
    #[arg(long, global = true)]
    json: bool,

    /// Routes file (default: relaykit.jsonl, or RELAYKIT_ROUTES)
    #[arg(long, global = true)]
    routes: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Register a routing rule
    AddRoute {
        /// Name of the event, such as deploy, or "*" for every signal
        #[arg(long)]
        signal: String,
        /// discord:VAR, slack:VAR, teams:VAR, webhook:VAR (VAR holds the URL), or a plain label
        #[arg(long)]
        destination: String,
        /// Higher numbers are sent first
        #[arg(long, allow_negative_numbers = true)]
        priority: Option<i32>,
    },
    /// Dispatch a signal to matching routes
    Dispatch {
        /// Name of the event, such as deploy
        #[arg(long)]
        signal: String,
        /// Extra detail as key=value; repeatable
        #[arg(long)]
        field: Vec<String>,
        /// A sentence to show under the signal name, or "-" to read it from standard input
        #[arg(long, allow_hyphen_values = true)]
        message: Option<String>,
        /// Deliver the signal. Without this, only show where it would go.
        #[arg(long)]
        send: bool,
    },
    /// Delete matching routes
    RemoveRoute {
        /// Name of the event
        #[arg(long)]
        signal: String,
        /// Destination exactly as `routes` lists it
        #[arg(long)]
        destination: String,
    },
    /// List configured routes
    Routes,
    /// Check that every route's environment variable is set
    Check,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Route {
    signal: String,
    destination: String,
    priority: i32,
}

#[derive(Clone, Debug, Serialize)]
struct DispatchResult {
    timestamp: String,
    signal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    fields: BTreeMap<String, String>,
    destinations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    deliveries: Vec<Delivery>,
}

#[derive(Clone, Debug, Serialize)]
struct Delivery {
    destination: String,
    /// "sent", "failed" or "skipped"
    status: &'static str,
    detail: String,
}

fn normalize(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// Holds off other copies of relaykit that want to change the routes file, until
/// the returned file is dropped. Windows locks would also stop the file being
/// read, so this is for Unix only.
fn lock(path: &Path) -> Result<Option<File>, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let problem = |error| format!("Unable to lock routes: {error}");
        loop {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(problem)?;
            file.lock().map_err(problem)?;
            // The one waited for may have put a new file in this one's place.
            let held = file.metadata().map_err(problem)?.ino();
            if std::fs::metadata(path).is_ok_and(|now| now.ino() == held) {
                return Ok(Some(file));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

fn add_route(path: &Path, route: &Route) -> Result<(), String> {
    // A last line without a newline would swallow the new route.
    let joined =
        std::fs::read(path).is_ok_and(|bytes| bytes.last().is_some_and(|byte| *byte != b'\n'));
    let mut line = serde_json::to_string(route).map_err(|error| error.to_string())?;
    line.push('\n');
    if joined {
        line.insert(0, '\n');
    }
    // One write, so that two copies adding at once cannot mix their lines.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("Unable to open routes: {error}"))?
        .write_all(line.as_bytes())
        .map_err(|error| format!("Unable to write route: {error}"))
}

fn read_routes(path: &Path) -> Result<Vec<Route>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }

    let file = File::open(path).map_err(|error| format!("Unable to read routes: {error}"))?;
    let reader = BufReader::new(file);
    let mut routes = Vec::new();

    for (number, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        // Some Windows editors put an invisible mark before the first line.
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        routes.push(serde_json::from_str(line).map_err(|error| {
            format!(
                "{} line {} is not a route: {error}",
                path.display(),
                number + 1
            )
        })?);
    }
    Ok(routes)
}

fn parse_fields(values: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut fields = BTreeMap::new();
    for value in values {
        let (key, field_value) = value
            .split_once('=')
            .ok_or_else(|| format!("Field must use key=value syntax: {value}"))?;
        if key.trim().is_empty() || field_value.trim().is_empty() {
            return Err(format!("Invalid field: {value}"));
        }
        let key = normalize(key);
        if fields.contains_key(&key) {
            return Err(format!("Field given twice: {key}"));
        }
        fields.insert(key, field_value.trim().to_string());
    }
    Ok(fields)
}

/// Output piped from another command. Bytes that are not text are replaced, so an
/// odd character in a log does not stop the alert.
fn from_stdin() -> Result<String, String> {
    let mut bytes = Vec::new();
    // Far more than any chat shows; `yes` must not fill the memory.
    std::io::stdin()
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Unable to read standard input: {error}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn matching_destinations(routes: &[Route], signal: &str) -> Vec<String> {
    let signal = normalize(signal);
    let mut matching: Vec<Route> = routes
        .iter()
        // A route for "*" hears every signal.
        .filter(|route| normalize(&route.signal) == signal || normalize(&route.signal) == "*")
        .cloned()
        .collect();
    matching.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.destination.cmp(&right.destination))
    });

    let mut destinations = Vec::new();
    for route in matching {
        if !destinations.contains(&route.destination) {
            destinations.push(route.destination);
        }
    }
    destinations
}

fn send_all(destinations: &[String], signal: &delivery::Signal) -> Vec<Delivery> {
    destinations
        .iter()
        .map(|destination| {
            let (status, detail) = match delivery::parse_target(destination) {
                None => ("skipped", "label only, nothing to send to".to_string()),
                Some((kind, variable)) => match delivery::webhook_url(variable) {
                    Err(problem) => ("failed", problem),
                    Ok(url) => match delivery::deliver(kind, &url, signal) {
                        Ok(code) => ("sent", format!("HTTP {code}")),
                        Err(error) => ("failed", error),
                    },
                },
            };
            Delivery {
                destination: destination.clone(),
                status,
                detail,
            }
        })
        .collect()
}

fn remove_route(path: &Path, signal: &str, destination: &str) -> Result<usize, String> {
    // Removing from a file that is not there must not create it.
    let _lock = if path.exists() { lock(path)? } else { None };
    let routes = read_routes(path)?;
    let signal = normalize(signal);
    let kept: Vec<&Route> = routes
        .iter()
        .filter(|r| !(normalize(&r.signal) == signal && r.destination == destination.trim()))
        .collect();
    let removed = routes.len() - kept.len();
    if removed > 0 {
        let mut text = String::new();
        for route in kept {
            text.push_str(&serde_json::to_string(route).map_err(|e| e.to_string())?);
            text.push('\n');
        }
        // Write beside the file and rename, so a crash cannot leave half a file.
        // A linked file is replaced where it lives, and keeps who may read it.
        let real = path.canonicalize().map_err(|e| e.to_string())?;
        let temporary = real.with_extension("tmp");
        std::fs::write(&temporary, text)
            .and_then(|()| std::fs::metadata(&real))
            .and_then(|old| std::fs::set_permissions(&temporary, old.permissions()))
            .and_then(|()| std::fs::rename(&temporary, &real))
            .map_err(|e| format!("Unable to write routes: {e}"))?;
    }
    Ok(removed)
}

fn valid_destination(destination: &str) -> bool {
    !destination.trim().is_empty()
        && destination.chars().count() <= 128
        && !destination.chars().any(char::is_control)
        // A raw URL would store the webhook secret in the routes file.
        && !destination.contains("://")
        && !address(destination)
}

/// A web address written without "https://", such as `hooks.slack.com/services/…`.
fn address(destination: &str) -> bool {
    destination.trim().split_once('/').is_some_and(|(host, _)| {
        !host.contains(char::is_whitespace)
            && host.split('.').count() > 1
            && host.split('.').all(|part| !part.is_empty())
    })
}

/// Looks like it should be sent somewhere, but would be kept as a plain label.
fn misspelled(destination: &str) -> bool {
    let destination = destination.trim();
    destination.split_once(':').is_some_and(|(kind, _)| {
        ["discord", "slack", "teams", "webhook"].contains(&normalize(kind).as_str())
    }) && delivery::parse_target(destination).is_none()
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("relaykit: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<bool, Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let named: Option<std::path::PathBuf> = cli.routes.or_else(|| {
        // CI sets a variable to "" when its value is missing.
        std::env::var_os("RELAYKIT_ROUTES")
            .filter(|v| !v.is_empty())
            .map(Into::into)
    });
    // A mistyped file name must not look like a setup with nothing wrong in it.
    if let Some(file) = named.as_deref() {
        if !file.exists() && !matches!(cli.command, Commands::AddRoute { .. }) {
            return Err(format!("routes file {} does not exist", file.display()).into());
        }
    }
    let path = named.unwrap_or_else(|| ROUTES_FILE.into());
    let path = path.as_path();

    match cli.command {
        Commands::AddRoute {
            signal,
            destination,
            priority,
        } => {
            let signal = normalize(&signal);
            if misspelled(&destination) {
                return Err(format!(
                    "{destination} would never be sent; write it as discord:VAR, slack:VAR, \
                     teams:VAR or webhook:VAR, with VAR made of letters, digits and _"
                )
                .into());
            }
            if signal.is_empty() || !valid_destination(&destination) {
                return Err("invalid signal or destination (for a webhook, use \
                     discord:VAR, slack:VAR, teams:VAR or webhook:VAR, not the URL)"
                    .into());
            }

            let route = Route {
                signal,
                destination: destination.trim().to_string(),
                priority: priority.unwrap_or(0),
            };
            let _lock = lock(path)?;
            let exists = read_routes(path)?
                .iter()
                .any(|r| r.signal == route.signal && r.destination == route.destination);
            if exists {
                return Err(format!(
                    "route {} -> {} already exists (remove it first to change it)",
                    route.signal, route.destination
                )
                .into());
            }
            add_route(path, &route).map_err(std::io::Error::other)?;

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&route)?);
            } else {
                println!("Added route {} -> {}", route.signal, route.destination);
            }
        }
        Commands::RemoveRoute {
            signal,
            destination,
        } => {
            let removed = remove_route(path, &signal, &destination)?;
            if cli.json {
                println!("{}", serde_json::json!({ "removed": removed }));
            } else {
                println!("Removed {removed} route(s)");
            }
            return Ok(removed > 0);
        }
        Commands::Dispatch {
            signal,
            field,
            message,
            send,
        } => {
            // An unset "$EVENT" in a script must not reach the routes for "*".
            if normalize(&signal).is_empty() {
                return Err("the signal name is empty".into());
            }
            let fields = parse_fields(&field).map_err(std::io::Error::other)?;
            let message = match message {
                Some(m) if m == "-" => Some(from_stdin()?),
                other => other,
            };
            let routes = read_routes(path).map_err(std::io::Error::other)?;
            let mut result = DispatchResult {
                timestamp: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                signal: normalize(&signal),
                // An unset "$MESSAGE" in a script should not add a blank line.
                message: message
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty()),
                fields,
                destinations: matching_destinations(&routes, &signal),
                deliveries: Vec::new(),
            };
            if send {
                result.deliveries = send_all(
                    &result.destinations,
                    &delivery::Signal {
                        name: &result.signal,
                        timestamp: &result.timestamp,
                        message: result.message.as_deref(),
                        fields: &result.fields,
                    },
                );
            }
            let delivered = !result.deliveries.iter().any(|d| d.status == "failed")
                && (!send || result.deliveries.iter().any(|d| d.status == "sent"));

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if result.destinations.is_empty() {
                println!("No routes matched {}", result.signal);
            } else {
                println!("Signal: {}", result.signal);
                if result.deliveries.is_empty() {
                    for destination in &result.destinations {
                        println!("Route: {destination}");
                    }
                }
                for d in &result.deliveries {
                    println!("{}: {} ({})", d.status, d.destination, d.detail);
                }
            }
            return Ok(delivered);
        }
        Commands::Check => {
            let routes = read_routes(path).map_err(std::io::Error::other)?;
            let problems: Vec<(&Route, String)> = routes
                .iter()
                .filter_map(|r| {
                    let (_, variable) = delivery::parse_target(&r.destination)?;
                    Some((r, delivery::webhook_url(variable).err()?))
                })
                .collect();
            let missing: Vec<&Route> = problems.iter().map(|(r, _)| *r).collect();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&missing)?);
            } else {
                for (r, problem) in &problems {
                    println!("{} -> {}: {problem}", r.signal, r.destination);
                }
                println!("{} route(s), {} not ready", routes.len(), missing.len());
            }
            return Ok(missing.is_empty());
        }
        Commands::Routes => {
            let mut routes = read_routes(path).map_err(std::io::Error::other)?;
            routes.sort_by(|left, right| {
                right
                    .priority
                    .cmp(&left.priority)
                    .then_with(|| left.signal.cmp(&right.signal))
                    .then_with(|| left.destination.cmp(&right.destination))
            });

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&routes)?);
            } else if routes.is_empty() {
                println!("No routes configured");
            } else {
                for route in routes {
                    println!(
                        "{} -> {} (priority {})",
                        route.signal, route.destination, route.priority
                    );
                }
            }
        }
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(signal: &str, destination: &str, priority: i32) -> Route {
        Route {
            signal: normalize(signal),
            destination: destination.to_string(),
            priority,
        }
    }

    #[test]
    fn matches_signals_case_insensitively() {
        let routes = vec![route("trade-open", "#alerts", 0)];
        assert_eq!(
            matching_destinations(&routes, "TRADE-OPEN"),
            vec!["#alerts"]
        );
    }

    #[test]
    fn orders_higher_priority_first() {
        let routes = vec![
            route("trade-open", "#general", 1),
            route("trade-open", "#urgent", 10),
        ];
        assert_eq!(
            matching_destinations(&routes, "trade-open"),
            vec!["#urgent", "#general"]
        );
    }

    #[test]
    fn removes_duplicate_destinations() {
        let routes = vec![
            route("trade-open", "#alerts", 1),
            route("trade-open", "#alerts", 2),
        ];
        assert_eq!(
            matching_destinations(&routes, "trade-open"),
            vec!["#alerts"]
        );
    }

    #[test]
    fn parses_fields() {
        let fields = parse_fields(&["Symbol=EURUSD".to_string(), "Side=BUY".to_string()]).unwrap();
        assert_eq!(fields.get("symbol").map(String::as_str), Some("EURUSD"));
    }
}

#[cfg(test)]
mod teams_spelling {
    use super::*;

    #[test]
    fn a_broken_teams_route_is_not_kept_as_a_label() {
        assert!(misspelled("teams:my-hook"));
        assert!(misspelled("Teams : HOOK!"));
        assert!(!misspelled("teams:TEAM_HOOK"));
    }
}
