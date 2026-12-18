# Band Selector

Open-source rooted (`su`) Android cellular frequency band selector built with **Rust** (`bandd`) and **Flutter (Material 3)**.

Enumerates hardware-supported cellular bands across GSM, UMTS/WCDMA, CDMA/EVDO, TD-SCDMA, LTE, and 5G NR (SA/NSA where reported) and allows per-band toggling plus per-family **Select All** / **Deselect All**.

> [!CAUTION]
> **Experimental Software & Disclaimer of Responsibility**
>
> This application is **experimental software** under active development and has not been exhaustively tested across all devices, modems, carriers, or OEM firmware versions. It is provided **"AS IS"**, without warranty of any kind, express or implied.
>
> **Use entirely at your own risk.** The authors and contributors assume **no responsibility or liability whatsoever** for **ANY** action taken using this app or any resulting consequences — including, without limitation, loss of cellular or emergency calling connectivity, modem or NVRAM corruption, soft/hard bricked devices, failed OTA updates, data loss, voided warranties, or carrier/regulatory violations.

> **Root & Modem Risk Warning**
>
> - **NVRAM Persistence (MediaTek / Pixel):** On MediaTek (`AT+EPBSEH` / `AT+EPBSE`) and Google Tensor (`AT+GOOGSETNV`) devices, band changes can persist in modem NVRAM across reboots, SIM swaps, and Factory Resets. Always tap **Reset to Stock** before taking an OTA update or relinquishing temporary root.
> - **Emergency Calls & Connectivity:** Disabling bands used by your local carriers or emergency networks can interrupt cellular service. Read-Only / Dry-Run mode is **ON by default** until you explicitly unlock writes.
> - **Zero Raw Partition Writes:** `bandd` never writes `/dev/block/*`, `nvram`, `nvdata`, `proinfo`, `vbmeta`, or `md1img`, never calls `setenforce 0`, and never modifies `persist.*` properties without explicit confirmation.

## SoC Support Matrix

| Tier | SoC / Modem | Transport | Persistence |
|---|---|---|---|
| **Tier 1** | **MediaTek Dimensity / Helio** | `/dev/socket/rild-atci` / `pttycmd*` / `IMtkRadioExModem` fallback (`AT+EPBSEH` / `AT+EPBSE`) | Persistent in modem NVRAM (pre-write stock snapshot enforced) |
| **Tier 1** | **Qualcomm Snapdragon** | Pure-Rust QRTR (`AF_QIPCRTR`) + QMI `DMS 0x0045` / `NAS 0x0031,0x0033,0x0034,0x0045` | Volatile default (`0x00`; reboot restores stock) |
| **Tier 2 (Experimental)** | **Google Tensor (Pixel 6–10)** | `/dev/umts_router` (`AT+GOOGGETNV` / `AT+GOOGSETNV`, allowlisted basebands `5123`/`5300`/`5400`) | Persistent in `nv_normal.bin` |
| **Tier 2 (Experimental)** | **Unisoc / Spreadtrum** | `/dev/stty_lte*` (`AT+SPBANDCTRL` / `AT+SPLOCKBAND`) + EngineerMode fallback | Firmware dependent |
| **Tier 3 (Fallback)** | **Samsung Exynos / HiSilicon Kirin** | Samsung ServiceMode launcher (`*#2263#`) / live active-band telemetry | Read-only / OEM UI |

## Architecture

- **`rust/` (`libbandd.so`)**: Isolated pure-Rust root daemon communicating over NDJSON `stdin`/`stdout`, containing AT/QMI codecs, safety guardrails, context-aware PII redaction, and CLI test fixtures (`--mock=dimensity9300` / `--mock=snapdragon`, used by `cargo test` only and not exposed in-app).
- **`android/`**: Thin Kotlin layer using `libsu:core` + `libsu:service` (`OemFallbackRootService`), SIM/network telemetry (`SubscriptionManager` / `TelephonyManager`), and zero-permission Storage Access Framework (SAF) + `FileProvider` `.txt` log export.
- **`lib/`**: Flutter Material 3 UI (`Bands` + `Log` tabs) with `dynamic_color`, staged edits, Read-Only mode, 1-tap Reset to Stock, always-on background `DEBUG` logging (`INFO` shown by default), and full `DEBUG` `.txt` export.

## Building on Windows 11

### Prerequisites

- Flutter 3.50+ / Dart 3.14+
- Android SDK (`compileSdk 36`, `minSdk 28`) & **NDK `30.0.16248370`** (`ANDROID_NDK_HOME` pointing to NDK `30.0.16248370`)
- Visual Studio 2022/2026 C++ Build Tools + Rust MSVC toolchain (`rustup target add aarch64-linux-android`)
- `cargo-ndk` (`cargo install cargo-ndk --locked`)

### Commands

```powershell
# 1. Rust unit/E2E tests and Android arm64-v8a cross-build
cd rust
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo ndk -t arm64-v8a --platform 28 build --release --bin bandd
cd ..

# 2. Flutter analysis, tests, and shrunk release APK (R8 Full Mode)
flutter pub get
flutter analyze
flutter test
flutter build apk --release --target-platform android-arm64
```

## Bug Reports

Use **Log -> Export Logs** to save or share a redacted `.txt` diagnostic bundle (includes device metadata, `DEBUG` events, and stock recovery info) and attach it to a GitHub issue.

## License

Licensed under the [GNU General Public License v3.0](LICENSE).
