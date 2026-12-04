## [Unreleased]

## [7.0.0]

- Add optional `trigger-now-input` on `TriggerContext` (WIT 7). Older WIT apps keep working and never see the field.
- Hosts may pass `trigger-now-input` as a fifth argument to `TriggerContext.new` (JSON object string); omit or pass `nil` for normal polling.
- Add per-trigger `trigger-now-config(trigger-id)` on the `triggers` interface (WIT 7). Return `"{}"` when unused; return a JSON Schema Draft 2020-12 object schema whose `properties` become one-shot trigger-now fields filled into `TriggerContext.trigger-now-input`. Invalid/missing config is ignored (no crash, no UI).

## [6.0.0]

- Read action and trigger schemas without a connection with WIT 6. For earlier binaries, schema reads try an empty in-memory connection and return `connection_required` if the call fails.

## [0.1.0] - 2025-01-27

- Initial release
