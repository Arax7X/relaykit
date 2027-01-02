# Changelog

## Unreleased

- `--message -` reads the message from standard input, so the output of a command can be sent.
- A Teams post that is turned away for coming too often, which Teams reports with HTTP 200, is retried and no longer shown as sent.
- A webhook address written without `https://` is refused; it was saved, secret and all, as a label that is never sent.
- A message that begins with a dash, such as a list of changes, and a negative `--priority` are accepted.
- Cutting the output short, as with `| head`, no longer ends in a panic.
- Routes added or removed at the same time no longer damage the routes file or undo each other (on Linux and macOS).
- Teams is named in the help, and a broken teams: route is refused.
- teams:NAME routes post to a Microsoft Teams webhook.
- `remove-route` changes a linked routes file where it lives instead of replacing the link, and keeps its permissions.
- `dispatch --message "text"` adds a sentence under the signal name.\n- An empty `RELAYKIT_ROUTES` is treated as not set.
- A routes file named with `--routes` or `RELAYKIT_ROUTES` that does not exist is reported; `check` used to pass on it.
- Spaces and line ends around a webhook URL are ignored, and `check` reports a value that is not an `https` URL.
- An empty signal name is refused; it used to be sent to every `*` route.
- A destination such as `Discord:HOOK` or `slack: HOOK` is refused instead of becoming a label that is never sent.
- A route for the signal `*` receives every signal, for an audit channel.
- A routes file saved with a byte order mark (common on Windows) is read.

## 0.2.1

- Adding the same route twice is refused
- A damaged routes file is reported with its name and line number
- Every option in `--help` now has a description

## 0.2.0

- `dispatch --send` delivers to Discord, Slack and JSON webhooks
- Webhook URLs come from environment variables and are never stored
- `remove-route`
- Retry once when rate limited
- Non-zero exit code when delivery fails

### Changed

- Destinations containing `://` are now rejected
