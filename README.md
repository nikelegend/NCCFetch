# NCCFetch

**Native Rust download manager for Windows · Trình quản lý tải xuống**

NCCFetch is an original implementation inspired by common download-manager workflows. It is not Internet Download Manager and does not claim identical speeds, protocol support, browser authentication or feature parity. It currently targets direct HTTP/HTTPS downloads.

## Tính năng / Features

- Rust native desktop (egui/eframe + Windows) with Vietnamese and English UI, light/dark preferences, compact 810×430 default window, native-style toolbar and dense download list with per-file details.
- Priority and scheduled-start queue, up to four concurrent files, batch URL entry, file-type categories, 1–16 connections per eligible file, file size/progress, transfer rate and ETA, pause/resume individually or all, aggregate speed limit, retries and expired-URL replacement for paused/failed items. Each file downloads to separate partial data in a unique directory next to its chosen destination; durable per-job metadata in LocalAppData/NCCFetch.
- HTTP byte ranges are validated, not guessed. Parallel/resume only when the server confirms exact byte ranges and a compatible strong validator. The adaptive scheduler uses a bounded pool of durable chunks (up to 8 per configured connection, max 128 total). Finished chunks free a worker slot for the next pending chunk; old partial plans retain their original geometry. This is adaptive chunk scheduling, not live splitting of an in-flight range. Servers that do not support safe ranges use a single sequential transfer; after an interruption it may have to start again. A changed remote file cannot silently be mixed with old bytes.
- Finished file is published only after segments have the expected lengths, and existing user files are not overwritten.
- Chrome and Edge Manifest V3 extension: direct URL handoff, context menu, explicit current-tab direct-file picker, optional download interception. Native Messaging is local and origin-scoped. It does not transmit browser cookies, credentials, or page content; session-only, expired/signed links may need the original browser. No DRM or access restriction bypass.

## Build (GitHub Actions only)

Do **not** build on the owner's PC. On the public repository, the Windows CI workflow runs loopback tests, builds the Rust binaries and produces a portable artifact named NCCFetch-Windows-x64 containing the app, native messaging host, extension and scripts.

1. Go to Actions → Windows CI & Portable Release → successful run.
2. Download the artifact and extract the inner NCCFetch-Windows-x64.zip. Verify SHA-256 using the included checksum. Extract to a permanent folder, e.g. J:\NCCFetch\dist\NCCFetch.
3. Run nccfetch.exe. It is a prototype unsigned binary from this repository; verify provenance before running. Do not bypass Windows security warnings.
4. For Chrome/Edge integration follow extension/README.md. Browser permission grants/extension installation are separate from app building. Automatic interception is OFF by default; enable only if desired. Both browsers may supply different extension IDs — register only your actual installed IDs.

Preferred browser workflow: context-menu handoff for a direct HTTP(S) link; if the browser's own download is already authenticated or URL expires, continue in the browser unless you have a new permitted direct URL. The program does not promise downloading streaming video platforms, protected/copyrighted media, torrents, FTP or arbitrary websites.

## Update checks
NCCFetch can automatically check the official nikelegend/NCCFetch GitHub stable release once a day while running (disable in Settings). The app follows the official stable latest-release URL without API quotas, compares numeric versions, rejects unexpected origins, and can download a package only after the user clicks the download button. It verifies the exact published SHA-256 checksum asset and package size from the fixed official GitHub release before publishing a new ZIP under the selected folder. It never executes, replaces, or elevates unsigned binaries. Manually extract the verified ZIP after closing the old app, and re-register the extension host if its path changes. GitHub release checksums are integrity checks, not independent code signatures. Update checks require an actual stable GitHub release; CI artifacts alone do not count as releases. Version-tagged builds are published by the tag-gated GitHub Actions release job after Windows tests, build and checksum validation pass.

## Crash/resume design

Partial files are durable and job state is restored. Strong validation, exact Content-Range, no unsafe append on 200 responses, and atomic finalization protect against corrupted joins; when safe continuity cannot be verified, restart the transfer or surface a recoverable error. User may leave tasks paused between sessions. Processor, disk, server throttling, bandwidth and network latency determine throughput; multiple connections can help but do not guarantee IDM speeds.

## Testing

The GitHub workflow runs Rust unit/integration tests with a deterministic local loopback HTTP fixture (no external downloads), including uneven-worker replenishment, dropped-range retry, legacy partial-plan compatibility, pause/reopen/resume, 200 fallback, resource changes and malformed range responses. The extension mock tests also verify cancellation only after a durable GUI acknowledgment and browser fallback. Build success does not certify physical browser integration or sudden-power-off behavior on every filesystem. Before calling a release stable, test the actual portable app on Windows plus Chrome and Edge using a non-sensitive test file; compare hashes, observe reconnect, no duplicate browser download, and measure a fair single vs parallel speed comparison.

## Security and privacy

Only explicit HTTP(S) downloads. No automatic execution of files; choose a save location and inspect files before opening. Credentials, downloaded files, state and runtime logs are never committed. Direct URLs can contain sensitive query tokens; don't paste private URLs into bug reports. The native messaging registry is installed per user with explicit extension IDs. This repository is public. Do not disclose private URLs or user data.

## Planned next release checks

A hardened v1 would add recurring bandwidth/deadline policies, browser-session-aware link refresh that does not collect credentials, signed installer and extension store publication, native UI screenshot/performance QA, and additional tests. Feature parity with proprietary IDM requires those measured iterations rather than merely imitating its controls.
