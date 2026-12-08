# OpenMeeting Notes

Free, private, **offline** meeting recorder, transcriber and AI note-taker for **macOS and Windows**.
Record → Transcribe → TL;DR + Summary → Ask AI → Export. No account, subscription, telemetry or cloud AI.

## Download (for your team)

Get the latest installers from this repository's **Releases** page:

- **Mac (Apple Silicon):** download the `.dmg`, open it, drag **OpenMeeting Notes** into Applications.
  First launch: right-click the app → **Open** → **Open**. On macOS 15 or later, if it's blocked: System Settings → Privacy & Security → **Open Anyway**.
- **Windows 10/11 (64-bit):** download `…_x64-setup.exe` and run it. If "Windows protected your PC" appears, click **More info → Run anyway**.

These warnings appear because the app isn't signed with paid Apple/Microsoft certificates. Signing can be added later (see below).

On first launch the setup screen recommends AI models for that computer and downloads them once (about 1.6–3 GB). After that everything works offline.

## Features

- Recording: microphone (Mac & Windows); computer audio and mic + computer audio (Windows, via WASAPI loopback). Pause/resume, live levels, typed notes, highlights, crash-safe 1-minute chunks with automatic recovery.
- Import: MP3, WAV, M4A/AAC, FLAC, OGG, MP4, MOV (decoded on-device).
- Transcription: whisper.cpp, ~99 languages, 10-minute checkpointed passes, silence detection, timestamps, click-to-play, editing (original kept).
- **Audio clean-up (first step):** before transcribing, the app filters rumble and hum, reduces noise with DPDFNet (limited to 12 dB so voices aren't distorted), applies a gentle speech EQ and evens out quiet and loud voices. Measured with Whisper on test meetings: 29.9 → 23.7 % word errors with hum and hiss, 34 → 32 % in a noisy, echoey room, no change on clean audio. The original recording is kept for playback. Turn it on or off for each recording or import (Record/Import screens; also when re-transcribing); the default is in Settings.
- **Who said what:** after transcribing, the app tells the voices apart on this computer (sherpa-onnx: pyannote segmentation + 3D-Speaker voice prints), when you give the number of people, re-checks every 1.5-second stretch against the voices found and moves turns the grouping got wrong, joins voices whose voice prints match (one person is often split into two or three "speakers" when their tone or distance from the mic changes), labels every line, then asks you to name each person — with short clips taken from moments when only that person is talking (so you hear one voice, not crosstalk) and the words said, "same person as…" to join two entries, and names remembered from earlier meetings. If people say who they are ("I'm Sarah", "my name is…", "Mike here"), those names are filled in automatically (with the quote, so you can check), and a voice that introduced itself as two different people is split in two. The summary, TL;DR, action-item owners and the exported transcript then use the names. Voices that still sound alike are flagged on the naming screen ("Sounds similar to Speaker 3 — Same person"), and very brief voices show their closest match. Saying how many people spoke (Record/Import screens) makes it more accurate. Or choose **Ignore speakers — just the information** for any recording or import (default in Settings; change later from the meeting's ⋯ menu): no naming step, and the transcript, notes and exports leave out who said what.
- AI (llama.cpp, Qwen3 models): one-page **TL;DR**, 10 summary templates + custom templates, hierarchical summarization for long meetings, action items, AI titles, mind maps, Ask AI about one meeting or the whole library.
- Updates: a "new version available" prompt linked to this repository's Releases.
- Library: search across titles, dates, transcripts, summaries and notes (SQLite FTS5), tags, collections, favorites, archive.
- Export: PDF (print → Save as PDF), Word, Markdown, text, SRT, VTT, original audio.

## How releases are built

`.github/workflows/release.yml` builds both installers on GitHub's Mac and Windows machines:
1. compiles the local AI engines (`scripts/build-engines.sh`, pinned whisper.cpp v1.9.5 and llama.cpp b12441),
2. runs the core tests,
3. builds the app with Tauri and attaches the `.dmg` and `-setup.exe` to a GitHub Release.

Trigger it from the **Actions** tab → *Build installers* → **Run workflow**. The release is named after the version in `package.json` (e.g. **1.1.0**); running it again for the same version replaces that release's installers.

## Updates

The app checks this repository's latest Release about twice a day and shows a "new version available" bar with a Download button (Settings → About can turn this off or check now). Nothing is installed automatically; installing a new version over an old one keeps all meetings and models.

To publish a new version: bump `version` in `package.json` (the only place it's set), commit, push, then Run workflow.

## Develop locally

Requires Node 20+, Rust, CMake, and (Mac) Xcode or (Windows) Visual Studio Build Tools.
```
npm install
./scripts/build-engines.sh          # once
./scripts/fetch-diarizer.sh         # once — speaker + audio clean-up engines and models (prebuilt download)
npm run tauri dev                   # run the app
cd src-tauri && cargo test --lib    # core tests
OMN_TEST_LLM=/path/model.gguf OMN_ENGINES_DIR=engines-build/lb/bin cargo test --lib live_pipeline -- --ignored --nocapture
```

## Data locations

- Mac: `~/Library/Application Support/OpenMeeting Notes/` · Windows: `%APPDATA%\OpenMeeting Notes\`
- `Library/` holds the database and recordings; `Models/` holds AI models. Delete a meeting from its ⋯ menu.

## Optional: remove the security warnings

- Mac: Apple Developer Program ($99/yr) → Developer ID certificate → add `APPLE_CERTIFICATE`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` secrets (tauri-action signs and notarizes).
- Windows: Microsoft Trusted Signing (~$10/mo) or a code-signing certificate, configured under `bundle.windows` in `src-tauri/tauri.conf.json`.

## Known limitations
- Telling voices apart is good, not perfect: in tests it put about 85–90 % of talk time on the right person when the number of people was known or detected correctly. People with similar voices, crosstalk, and people who speak only briefly are the usual mistakes — fix them with "same person as…" in the naming step or the name menu on any transcript line.

- Mac: computer-audio capture (Zoom/Meet/Teams on the Mac itself) isn't in this cross-platform version yet — record with the microphone. Planned: ScreenCaptureKit support.
- Windows and Intel Macs run the AI on the processor, so summaries take longer than on Apple Silicon (a 1-hour meeting may take several minutes).
- Only Apple Silicon Macs are built by default (add an `x86_64-apple-darwin` row to the workflow for Intel Macs).

## License
MIT. Third-party: whisper.cpp & llama.cpp (MIT), sherpa-onnx (Apache-2.0, also linked into the small voice-print helper in tools/voiceprint) with pyannote segmentation 3.0 (MIT), 3D-Speaker ERes2Net (Apache-2.0) and DPDFNet-4 (Apache-2.0) models bundled, Tauri (MIT/Apache-2.0), Symphonia (MPL-2.0), cpal (Apache-2.0). Models are downloaded separately: Whisper (MIT), Silero VAD (MIT), Qwen3 (Apache 2.0).

**Dates and calendar:** each meeting is dated by when it was recorded — the date saved inside the file (phones, Voice Memos, Zoom, field recorders), a date in the file name, or the file's own times — not when it was added. Click the date under a meeting's title to correct it. The list is grouped by month, and the sidebar calendar marks days with recordings; click a day to see just those meetings.

**Notes that follow what people meant:** decisions and tasks are drafted with the exact words they came from, then each is re-read next to its part of the transcript: a date said about one task is not moved to another, the person asking is not made the owner, and priorities appear only when someone said so. Settings → Your Team lets you describe people, roles and your own terms (used for spelling names in transcripts and for understanding the meeting), and each meeting can have a one-line "What was this meeting for?". With 32 GB or more, the Premium model gives the most accurate notes.

**Voice library:** when you name the speakers, the app remembers what each person sounds like (on this computer). In later meetings it recognizes them, fills in their names and joins the extra "speakers" that are really them. Manage it in Settings → Your Team; "Learn from meetings I've already named" teaches it from older meetings.
