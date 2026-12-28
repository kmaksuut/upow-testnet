# Security policy

Treat all builds as experimental. Use disposable test wallets. Keep mainnet assets and private keys off test infrastructure.

## Report privately

Use the repository's private vulnerability reporting channel if enabled. Otherwise request a private contact from the maintainer without disclosing technical details publicly. Include the affected version, network ID, operating system, expected result and a sanitized reproduction using synthetic data. Never include passphrases, recovery codes, tokens, private profiles, full database files or device identifiers.

## Trust boundaries

- The administrator controls the local node API. Keep it on loopback. An authorization token does not turn this into a public RPC service.
- The network accepts untrusted peers. Use multiple independently operated archives. Check tip IDs and cumulative work, not just heights.
- Keep the gateway on an authenticated private overlay. Use separate read, transaction submission and work tokens. Rotate each independently. Disable access if a credential is exposed.
- The gateway reports wallet state. The wallet signs locally. Device compromise, a malicious website or a dishonest gateway can still mislead a user. Verify backup recovery and compare payment details on a trusted device.
- Keep release signing keys separate from CI and hosting. Never upload a personal checkout, runtime directory or Git history without review.

## Before publication

Run `cargo audit --file <lockfile>` for every Rust lockfile, `cargo deny --locked --config deny.toml check`, desktop `npm audit`, the Python requirements audit, Android lint and release tests. Check generated archives independently. Verify WebSocket origin checks and gateway authorization with the supplied self-tests. Retest a real network partition and recovery on separate hosts. Review build dependencies, signatures and artifact hashes before distributing binaries.

Automated checks cannot establish consensus safety, validate all dependency provenance or replace independent review. Historical Lean proofs cover specific models. They do not prove the complete Rust node, gateway or client code.

## Incident response

Isolate affected services, revoke exposed tokens, preserve sanitized evidence, compare independent chain tips and publish an incident notice. Suspend the affected operator's transaction gateway if necessary. Stopping one seed does not stop a decentralized chain. Never silently replace an existing chain or reuse its identity for incompatible rules.
