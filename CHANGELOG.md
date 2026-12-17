## [Unreleased]

- Enforce the 64 kB limit on action output before it is parsed or any file in it is uploaded, and on each trigger event (`AppBridge::EventTooLargeError`). Limits are measured in bytes.

## [6.0.0]

- Read action and trigger schemas without a connection with WIT 6. For earlier binaries, schema reads try an empty in-memory connection and return `connection_required` if the call fails.

## [0.1.0] - 2025-01-27

- Initial release
