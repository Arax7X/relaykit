# RelayKit

Route a signal to **Discord**, **Slack** or any **JSON webhook** from the command line.

Define once where each signal goes, then fire it from a script, cron job or CI step.

## Install

```bash
cargo install --git https://github.com/Arax7X/relaykit
```

## Quick start

A destination names the environment variable that holds the webhook URL, so the URL
itself is never written to disk.

```bash
export TEAM_HOOK="https://discord.com/api/webhooks/..."

relaykit add-route --signal deploy --destination discord:TEAM_HOOK --priority 10
relaykit add-route --signal deploy --destination "#audit"
relaykit dispatch  --signal deploy --field version=1.4 --field status=ok --send
```

```text
Added route deploy -> discord:TEAM_HOOK
Added route deploy -> #audit
Signal: deploy
sent: discord:TEAM_HOOK (HTTP 204)
skipped: #audit (label only, nothing to send to)
```

Without `--send`, `dispatch` only shows where the signal would go.

## Destinations

| Form | Sends |
|---|---|
| `discord:VAR` | A Discord message |
| `slack:VAR` | A Slack incoming-webhook message |
| `webhook:VAR` | JSON with `signal`, `timestamp` and `fields` |
| anything else | Nothing. It is a label for planning |

## Other commands

```bash
relaykit routes
relaykit remove-route --signal deploy --destination "#audit"
relaykit --json dispatch --signal deploy --send
```

Routes are stored in `relaykit.jsonl` in the current directory.

## Behaviour

- The exit code is non-zero if a delivery fails, or if `--send` delivered nothing.
- A rate-limited request (HTTP 429) is retried once.
- Field values cannot ping a Discord server or create Slack mentions.
- Webhook URLs must use `https`, redirects are not followed, and errors never print the URL.

## Tests

```bash
cargo test
```

The tests run the real binary against a small webhook server on `127.0.0.1`.
They do not post to Discord or Slack.

## License

MIT

## Separate route files

```sh
relaykit --routes staging.jsonl routes
RELAYKIT_ROUTES=prod.jsonl relaykit routes
```

Only `add-route` creates a named file. The other commands fail if it is missing.

## Checking the setup

`relaykit check` lists routes whose environment variable is missing or is not an `https` URL, and exits with a failure. Nothing is sent.

## One route for everything

```sh
relaykit add-route --signal "*" --destination slack:AUDIT_HOOK
```

A route for `*` receives every signal. A destination that also has its own route is sent to once.

## Adding a sentence

```sh
relaykit dispatch --signal deploy --message "Version 1.4 is live" --field status=ok --send
```

The sentence appears under the signal name. Webhooks receive it as `message`. An empty value is left out.

`--message -` reads it from standard input, as in `df -h | relaykit dispatch --signal disk --message - --send`.

## Microsoft Teams

`teams:NAME` posts to the Teams webhook held in `$NAME`.
