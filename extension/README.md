# NCCFetch browser integration (Chrome and Edge)

## Setup

1. Obtain the Windows release built by GitHub Actions and extract it to a stable folder. Keep nccfetch.exe and nccfetch_native.exe together.
2. Open chrome://extensions or edge://extensions. Enable Developer mode and choose Load unpacked, selecting this extension folder. Copy its 32-character ID. Repeat on the other browser if needed. Unpacked extensions are not published on either store and managed browser policy may disallow them.
3. In ordinary Windows PowerShell (no administrator required), run this from the release/project folder:

    powershell -NoProfile -File .\scripts\register-native-host.ps1 -HostExe "J:\NCCFetch\release\nccfetch_native.exe" -ChromeId "<Chrome ID>" -EdgeId "<Edge ID>"

    Supply the actual executable path instead of the example path. Omit the argument for a browser not used. If using both browsers, supply both IDs in the same invocation. Re-register after moving the binaries or changing extension IDs.
4. The extension popup offers Vietnamese and English. Paste a public direct HTTP(S) download URL or right-click a link, image, audio or video and select NCCFetch. The native host starts the desktop app and queues a durable request. An OK badge indicates the GUI has durably accepted the job (or an identical job is already active), not that the remote download has succeeded. Native host 0.5 and GUI 0.5 must be kept together.

## Auto-capture (optional, off by default)

Enable the switch in the extension popup. For ordinary safe, in-progress downloads, the extension pauses the browser download first, asks NCCFetch to durably enqueue the job and cancels the browser entry only after a GUI receipt. If the host is absent, rejects the request or times out, the original is resumed; in a timeout race, a duplicate desktop job may also exist. The extension waits at most 12 seconds for the native reply, ignoring any late reply, and the popup has a 15-second backup deadline. An uncertain confirmation warns you to check both download lists before retrying; automatic capture resumes the original instead of cancelling it. The bulk sender stops on uncertain confirmation so remaining links are not silently submitted. Very small files may complete before or during capture; these remain browser downloads. If completion races with cancellation after desktop acceptance, the extension warns of a possible duplicate. If a browser cancellation fails after acceptance, the browser item stays paused where possible and the badge warns you to check the download list. An identical active URL is deduplicated; a completed or failed history record does not swallow a fresh download. Existing files are not overwritten.

## Limitations and privacy

- The extension does not read cookies, passwords, authentication headers, or browsing history. When you explicitly click Find files on this tab, activeTab and scripting allow one-time extraction of direct file anchors (maximum 50), kept in the popup until you select and send them. No persistent host permissions or content scripts are granted.
- Supports direct HTTP(S) files, not blob/data/file links, protected streaming or HLS/DASH extraction. Incognito downloads are skipped. No DRM or session authentication bypass.
- Browser-session-only, expiring or signed links may fail because authentication is not forwarded. Keep auto-capture disabled for such downloads and download via the original website/browser if the desktop transfer fails. Signed direct URLs can be stored for pause/resume in local NCCFetch history; avoid sharing that history.
- Acknowledgment means a durable desktop download job exists. It does not guarantee that the remote source supports range requests or resume.
- Native messaging host registration grants only the exact extension IDs supplied to the registration script. Never register untrusted extensions. To remove integration, execute scripts/unregister-native-host.ps1; this does not remove inbox records or downloads.
- Browser loading and native messaging require a real installed/unpacked browser integration test. No browser cookies or headers are forwarded.
