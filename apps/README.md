# Private devnet clients

Use the network identifier `UPOW-DEVNET-0.8-A` and addresses beginning with `udv1`. The public L1 candidate is built separately. Never point these clients at a testnet database or give the mobile client a node administration token.

## Windows

The app uses a Tauri 2 WebView2 shell with a Svelte frontend. Use the matching private CLI. From the repository root in PowerShell with Rust, the Windows native C++ tools, WebView2 and Node installed, run

```powershell
cargo build --release --locked -p upow-cli
$triple = ((rustc -vV | Select-String '^host: ').Line -split ' ')[1]
New-Item -ItemType Directory -Force apps/desktop/src-tauri/binaries
Copy-Item target/release/upow-cli.exe "apps/desktop/src-tauri/binaries/upow-cli-$triple.exe"
npm ci --prefix apps/desktop
npm --prefix apps/desktop run check
npm --prefix apps/desktop run package:windows
```

Keep the desktop executable and `upow-cli.exe` together. A portable build assumes an existing WebView2 runtime. For an installer use `npm --prefix apps/desktop run installer:windows`. Verify signatures and test on a clean machine before distribution.

- **Overview** shows the latest available balance and local node state. A dash means unknown.
- **Wallet** manages addresses, local backups and payment confirmation. Verify the recipient, fee and burn before signing.
- **Activity** lists transfers for the selected account. **Explorer** needs a local node to query blocks and the mempool.
- **Solo miner** needs a current source of work. Verify the reward address and available memory.
- **Experiments** is a payment lab. **Settings** controls the node role and connection.

## Android

The app is ARM64 only. Build with a JDK 21 installation, Android SDK 36, NDK 27.1.12297006, Build Tools 35.0.0 and cached Gradle 8.11.1. Configure the Rust `aarch64-linux-android` target. Use an external keystore and `scripts/build-android-apk.ps1 -SkipDesktopCopy`. Provide `-PilotProfilePath` only for a private build. The generic APK contains no pilot profile.

1. Create a local address or restore an encrypted wallet. Make a portable backup immediately. Android Keystore protection alone does not survive uninstall or device loss.
2. Join the authorized private network. Tap **Connection** and import the operator's `upow-pilot-profile-v1` JSON. Check the chain identity and HTTPS gateway. Enter the read token and select **Done**. Changes to the URL clear the session tokens.
3. View balance and recent activity under **Wallet**. The foreground wallet polls approximately every five seconds. A gateway can omit or misreport history. Check an independent validator for sensitive decisions.
4. Select **Send**, enter an address, amount and separate submission token. Review the complete preview and sign locally. A pending payment needs a block before its first confirmation.
5. Select **Use for mining** or enter a reward address under **Miner**. Supply a temporary work token, choose CPU duty and confirm consent. Keep the screen on. Stop when finished. No local validator or database sync is required.

The phone needs a network profile and a trusted work provider for online features. A generic APK cannot discover a private gateway on its own. Never share encrypted wallet files and passwords together.

## Browser

Follow the [explorer instructions](explorer/README.md) and [worker instructions](web-miner/README.md). The explorer alone cannot mine. Avoid public exposure of the private gateway, its tokens and wallet activity.

The borderless mark in [brand/upow.svg](brand/upow.svg) is the source for web headers, desktop icons and Android resources. Keep the foreground inside the Android adaptive mask when regenerating assets.
