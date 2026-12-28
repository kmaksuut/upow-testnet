# U-PoW browser miner

Run a single opt-in CPU worker against a trusted private devnet archive. The worker uses the Rust `upow-pow` implementation compiled for WebAssembly. It supplies the nonce as a 64-bit integer. No wallet, recovery material, browser storage, pool shares or GPU backend are required.

## Build and check

From the repository root use a current Rust toolchain, Node.js and Python 3.

```sh
rustup target add wasm32-unknown-unknown
cargo build --locked --manifest-path apps/web-wallet/Cargo.toml --target wasm32-unknown-unknown --release
cargo build --locked --manifest-path apps/web-miner/Cargo.toml --target wasm32-unknown-unknown --release
node scripts/test-web-miner.mjs
python -B scripts/pilot-gateway.py --self-test
```

The separate mining lockfile isolates this build from the storage research workspace. The static module has no imports. A custom RNG fallback fails closed. The exported PoW functions require no random input. Do not reuse this build for key generation or signing.

## Private Windows operator

Use an existing private pilot installation with the pinned development network. Keep the data directory and IPC credentials accessible only to the operator. Check the current status before starting missing processes. Preserve the existing bind IP and authorized network. For the standard Tailscale pilot use

```powershell
$ip = (tailscale ip -4 | Select-Object -First 1)
./scripts/pilot-pc-server.ps1 -Action Status -BindIp $ip
# Only when the pilot is down
./scripts/pilot-pc-server.ps1 -Action Start -BindIp $ip -VpnMode tailscale_auto
```

A started native miner is idle until explicitly requested. The pilot launcher does not start browser mining. If the explorer is offline run `python -B apps/explorer/server.py` in one terminal. Run `./scripts/run-web-miner.ps1` in a second terminal for the work relay. Keep these terminals open. Neither command changes the VPN. Do not start duplicates if the ports are already in use.

Run `tailscale serve status`. Preserve the existing root mapping to 127.0.0.1:48800 and any unrelated services. If the private mining path is absent and available, use `tailscale serve --bg --https=443 --set-path=/mine http://127.0.0.1:48809`. Review [Serve configuration](https://tailscale.com/docs/features/tailscale-serve). Restrict device access with tailnet ACLs. Never use an Internet-facing proxy or Funnel here. Run `./scripts/run-web-miner.ps1 -CheckOnly` to check node identity, height and asset availability. This check never requests work.

The relay listens only on 127.0.0.1. Local testing uses `http://127.0.0.1:48809/mine/`. Remote work requests require the configured HTTPS origin and a signed-in user's identity header from the local Serve proxy. Treat local processes, the proxy and all authorized tailnet users as trusted. A local OS user could impersonate a proxy. A shared device or tagged host without a login may be refused. The relay cannot enforce miner honesty or protect an untrusted public deployment. Do not put the node API, control pipes, wallet or generic gateway under this path.

## Create a local wallet

Expand **Create a new address**. Use a unique passphrase of 16 or more characters. The separate wallet WebAssembly module uses the browser random number generator, the Rust ML-DSA-44 implementation and the standard Argon2id and AES-256-GCM keystore. A fresh worker creates the wallet and verifies the encrypted file by loading it again. Save the encrypted JSON file and keep the passphrase separately. Verify the address after restoring. Never share a private backup. Existing wallet addresses can be pasted directly.

Only timestamps for the last three successful creations are kept in browser storage for a rolling 24-hour limit. Browser storage is scoped to one origin and profile. Clearing it or using a different profile bypasses the limit. This is a user-interface safeguard, not identity enforcement. Other apps and validators remain unrestricted. No server-side registration occurs. Requesting a mining job discloses the selected public address. Browser extensions, a compromised website or a compromised host can still access keys at creation time. Use this feature only for private development funds.

## Mine

1. Open `/mine/` in a current browser. Copy a **public** devnet reward address from your wallet. Never paste a private key.
2. Choose 25%, 50% or 75% time duty for one worker. The actual whole-device CPU percentage depends on the platform. A single attempt uses 128 MiB plus overhead. The miner cannot guarantee safe temperatures.
3. Read the notice, confirm permission and press **Start mining**. Stop manually or hide the tab. Starting again requires explicit consent. Closing the tab cannot undo an already submitted candidate.
4. Check block ID, reward address, maturity and subsequent confirmations in the explorer or an independent validator. A provider constructs the template. The browser checks the chain, genesis, header, target binding, time window and nonce range. It cannot independently establish the correct chain tip, required difficulty or coinbase payment from the header alone.

## Verification boundaries

The private test used desktop Edge, one active worker and the existing archive. A successful submission at height 20,015 matched the active chain and paid 10 UPOW to the selected address. Tests also covered denial of a different origin, invalid address, unknown job, missing consent and a simulated hidden tab. No public readiness, multi-peer confirmation, unattended restart or mobile-browser performance claim follows from this test.
