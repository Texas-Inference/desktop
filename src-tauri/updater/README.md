# Updater public key

The app checks for updates at the configured release endpoint and installs only an update signed with the private half of the key in `public-key.txt`. Texas Inference maintainers generated the key pair on 6 Dec 2026 (minisign key ID `6893E966CAF2B2E4`). The private key and its password are stored offline, never in this repository, and are supplied to the release workflow only through the `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` secrets.

## Replacing the key (rotation)

1. On a machine with no network, run `pnpm tauri signer generate -w texas-inference-updater.key`. Choose a strong password.
2. Store the private key and its password offline in two sealed copies. The private key never enters this repository.
3. Replace the whole content of `src-tauri/updater/public-key.txt` with the one line in `texas-inference-updater.key.pub`. Lines that start with `#` are comments, and the placeholder word must be gone.
4. Run `cargo test -p ti-core updater` and `cargo test -p texas-inference updater`. The first proves the key parses, the second that the app sees it as configured.
5. Commit only `public-key.txt`.

The key is read at build time. A build made before step 3 never installs an update, whatever an update server answers.
