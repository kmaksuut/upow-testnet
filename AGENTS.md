# Contributor and agent guide

Read README.md and SECURITY.md first. For network or deployment work read OPERATOR.md and DEPLOYMENT.md. For client builds read apps/README.md. Use English for code, comments, documentation and user-facing strings.

## Boundaries

- The default profile is UPOW-DEVNET-0.8-A (udv1). The public-testnet CLI feature selects UPOW-TESTNET-1 (utn1). Verify with the network subcommand. Keep data directories and build targets separate.
- Do not silently change consensus, genesis, wire encoding, economic rules or proof fixtures. Record compatibility impact and add deterministic tests for any explicitly requested protocol change.
- Android is wallet and foreground solo miner only. Keep private keys on device. Treat gateway balances as unverified. The desktop owns its independent node lifecycle.
- Keep profiles, secrets, wallet files, machine paths, logs, databases and compiled binaries outside commits. Do not start a public service, connect a real wallet or stop a live node as part of automated tests.
- Historical Lean models and differential fixtures do not establish full implementation correctness. Report the exact scope of verification.

## Checks by change

- Rust workspace: cargo check --locked --workspace --all-targets. Run relevant package tests in release mode for real proof of work.
- Differential fixtures: cargo test --locked -p upow-consensus --test phase87_lean_differential --test phase89_lean_differential
- Desktop: npm ci --prefix apps/desktop, npm --prefix apps/desktop run check, npm --prefix apps/desktop run build and node scripts/test-desktop-guards.mjs
- Android: cargo test --release --locked --manifest-path apps/android/rust/Cargo.toml. Check the signed ARM64 build on an isolated emulator or test device.
- Gateway: python -B scripts/pilot-gateway.py --self-test
- Browser: follow .github/workflows/browser-miner.yml to build WASM before testing it.
- Network rehearsal: follow .github/workflows/public-l1.yml using disposable directories. Five local processes do not prove WAN resilience.

Keep patches focused. Inspect git status and git diff --check. Report tests run, omissions and remaining risks. Never claim a public launch from a local rehearsal.
