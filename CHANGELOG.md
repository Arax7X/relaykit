# Changelog

## 0.2.0

- `dispatch --send` delivers to Discord, Slack and JSON webhooks
- Webhook URLs come from environment variables and are never stored
- `remove-route`
- Retry once when rate limited
- Non-zero exit code when delivery fails

### Changed

- Destinations containing `://` are now rejected
