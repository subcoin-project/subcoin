# Install — Subcoin v2 M4-12

## Host
- Studio macOS.
- Target triple: `aarch64-apple-darwin`.
- Host triple in `pins.toml`: `aarch64-apple-darwin`.
- Other triples are out of scope for this milestone.

## Kit pins
`pins.toml` fixes every binary and manifest. Read it before you build.

Rust, release `1.100.1`, profile `minimal`, components `rustfmt` and `clippy`, LLVM `23.1.5`:

| Tool | Path | Commit | SHA-256 |
| --- | --- | --- | --- |
| rustc | `bin/rustc` | `20ddd01716a87c0fcf06ae4752d85a4abc15bcdf` (2026-11-25) | `e0dcbc50f9763a8e66cc16316bf6d70193897fa7059573f6fbedc5d4fad47359` |
| cargo | `bin/cargo` | `3acc79c0c` (2026-11-05) | `432da83b271c72c79fcb29a09d71a29f1fc6e7ccb09253545b7b0e1175908808` |

Verus, platform `macos_aarch64`, release `0.2026.12.20.7c69201`, commit `7c69201dc9760da87be2306d74fc2f281a4fbf50`, asset `913944459`, archive `verus.zip` SHA-256 `2b4d17369c8e8e19d20455cda8ac057685c0f0735483ea964f99f4c7ba56627c`:

| File | SHA-256 |
| --- | --- |
| `verus-arm64-macos/verus` | `f354b71ad913747eb83da0667957e92d406c9e8ad89e3de934403bf5702c49b3` |
| `verus-arm64-macos/z3` | `edae32f9e37ea4b5bb35310d72f0e352d0dc07626cac4e9e30bc1ea9a5bc8efb` |
| `verus-arm64-macos/vstd.vir` | `e11250c7bd8b0e6e9b9f0baed0c1123ea3b6a52258125ee34b439674de8c13c5` |
| `verus-arm64-macos/libvstd.rlib` | `1613708f63b5a4c8f616bf1467106572a916e78b771cee7414d924a6b61ec20a` |
| `verus-arm64-macos/rust_verify` | `4f9dbc17319c58a83c830526ee799610a1db1b95269955e56f7c72675256f529` |

Z3 `4.16.0` has source `verus-bundled` and file `verus-arm64-macos/z3`. Do not fetch a separate Z3.

TLC `v1.8.0`, artifact `936560269`, git revision `cc8aa015febd8504d74f19b475da489848af9de9`, build `2026.12.24.201134`, file `tla2tools.jar` SHA-256 `9b36e67cd0e1200c7c9cb7cb33ee3b23ace9df55d15e90a9a939f04a5a771ea1`.

JDK, provider `jdk4py`, Temurin `25.0.5.1+2`, file `jdk4py/java-runtime/bin/java` SHA-256 `2aa0eebf17e59ae9494595aa166e4ffe695128c895e757e6ced7312af68063bb`.

## Steps
1. Unpack the authenticated kit into a work directory. Do not move or rename files after unpack.
2. Run `bin/kit check`. It reads `pins.toml` and verifies the recorded SHA-256 values.
3. Check disk and RAM. Take the required floor and the free value from `bin/kit check`. Do not guess them. Stop if the floor is not met.
4. Check the toolchain. `bin/rustc --version` and `bin/cargo --version` must both print `1.100.1`. The kit toolchain is the only toolchain. Ignore the system one.
5. Re-verify checksums by hand: `shasum -a 256 bin/rustc bin/cargo`. Compare each line with `pins.toml`. One mismatch stops the install.
6. Run `RUSTC="$KIT/bin/rustc" "$KIT/bin/cargo" run --offline --locked -p xtask -- boundaries` to verify the dependency closure and forbidden-edge controls.
7. Build release binaries offline with `RUSTC="$KIT/bin/rustc" "$KIT/bin/cargo" build --release --offline --locked -p subcoind -p subcoin-replay -p fault-driver -p xtask`.
8. Save the build report, binary SHA-256 digests, and `pins.toml` beside the build output.

## xtask boundaries
- `xtask boundaries` enforces the allowed workspace and registry dependency graph via `cargo metadata --locked --offline`.
- No unapproved build scripts, proc-macros, SDK paths, or test-only dependencies may enter production binaries.

## Trust boundaries and limits
- The kit is authenticated. The SHA-256 values give integrity against the kit, not against another source.
- Offline is the default. No fetch runs at build time or at run time. A missing input is a failure, not a download.
- Network is loopback only. No public P2P until post-M4 P01–P03.
- One target triple only: `aarch64-apple-darwin`. Cross builds are unproven here.
- Rust is pinned to `1.100.1`. `rustfmt` and `clippy` come from the minimal profile components.
- One prover: the pinned Verus build. Z3 is the Verus-bundled binary.
- Not covered by this guide: signing, notarization, packaging, remote peers, and any second host triple.
