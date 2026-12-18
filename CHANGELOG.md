## [Unreleased]

- Connector HTTPS uses rustls with the system trust store instead of vendored OpenSSL. PKCS#12 client identities, including legacy RC2/3DES files, are read in pure Rust. A server certificate pinned through `ca_cert` must not be marked as a CA (`basicConstraints CA:TRUE`).

## [6.0.0]

- Read action and trigger schemas without a connection with WIT 6. For earlier binaries, schema reads try an empty in-memory connection and return `connection_required` if the call fails.

## [0.1.0] - 2025-01-27

- Initial release
