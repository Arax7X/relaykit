use chrono::{SecondsFormat, Utc};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
};

const ROUTES_FILE: &str = "relaykit.jsonl";

#[derive(Parser)]
#[command(name = "relaykit")]
#[command(about = "Route typed Discord signals to deterministic destinations")]
struct Cli {
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Register a routing rule
    AddRoute {
        #[arg(long)]
        signal: String,
        #[arg(long)]
        destination: String,
        #[arg(long)]
        priority: Option<i32>,
    },
    /// Dispatch a signal to matching routes
    Dispatch {
        #[arg(long)]
        signal: String,
        #[arg(long)]
        field: Vec<String>,
    },
    /// List configured routes
    Routes,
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
    fields: HashMap<String, String>,
    destinations: Vec<String>,
}

fn normalize(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn add_route(path: &Path, route: &Route) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("Unable to open routes: {error}"))?;
    writeln!(
        file,
        "{}",
        serde_json::to_string(route).map_err(|error| error.to_string())?
    )
    .map_err(|error| format!("Unable to write route: {error}"))
}

fn read_routes(path: &Path) -> Result<Vec<Route>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }

    let file = File::open(path).map_err(|error| format!("Unable to read routes: {error}"))?;
    let reader = BufReader::new(file);
    let mut routes = Vec::new();

    for line in reader.lines() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        routes.push(
            serde_json::from_str(&line).map_err(|error| format!("Invalid route entry: {error}"))?,
        );
    }
    Ok(routes)
}

fn parse_fields(values: &[String]) -> Result<HashMap<String, String>, String> {
    let mut fields = HashMap::new();
    for value in values {
        let (key, field_value) = value
            .split_once('=')
            .ok_or_else(|| format!("Field must use key=value syntax: {value}"))?;
        if key.trim().is_empty() || field_value.trim().is_empty() {
            return Err(format!("Invalid field: {value}"));
        }
        fields.insert(normalize(key), field_value.trim().to_string());
    }
    Ok(fields)
}

fn matching_destinations(routes: &[Route], signal: &str) -> Vec<String> {
    let signal = normalize(signal);
    let mut matching: Vec<Route> = routes
        .iter()
        .filter(|route| normalize(&route.signal) == signal)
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

fn valid_destination(destination: &str) -> bool {
    !destination.trim().is_empty()
        && destination.chars().count() <= 128
        && !destination.chars().any(char::is_control)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let path = Path::new(ROUTES_FILE);

    match cli.command {
        Commands::AddRoute {
            signal,
            destination,
            priority,
        } => {
            let signal = normalize(&signal);
            if signal.is_empty() || !valid_destination(&destination) {
                eprintln!("Invalid signal or destination");
                std::process::exit(1);
            }

            let route = Route {
                signal,
                destination: destination.trim().to_string(),
                priority: priority.unwrap_or(0),
            };
            add_route(path, &route).map_err(std::io::Error::other)?;

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&route)?);
            } else {
                println!("Added route {} -> {}", route.signal, route.destination);
            }
        }
        Commands::Dispatch { signal, field } => {
            let fields = parse_fields(&field).map_err(std::io::Error::other)?;
            let routes = read_routes(path).map_err(std::io::Error::other)?;
            let result = DispatchResult {
                timestamp: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                signal: normalize(&signal),
                fields,
                destinations: matching_destinations(&routes, &signal),
            };

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if result.destinations.is_empty() {
                println!("No routes matched {}", result.signal);
            } else {
                println!("Signal: {}", result.signal);
                for destination in result.destinations {
                    println!("Route: {destination}");
                }
            }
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

    Ok(())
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
