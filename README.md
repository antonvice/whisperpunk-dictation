![Whisperpunk — Hold to dictate. Release to paste.](banner.svg)

[![macOS 14+](https://img.shields.io/badge/macOS-14%2B-25263b?logo=apple)](https://github.com/antonvice/selflayer) [![Selflayer component](https://img.shields.io/badge/Selflayer-component-6355c6)](https://github.com/antonvice/selflayer) [![MIT](https://img.shields.io/badge/license-MIT-12646b)](LICENSE)

**English and Russian dictation for macOS.** Hold **Right ⌘** in an editor and speak. Release to paste into the focused field. No chat window or command mode is needed. If delivery fails, open [Punk Bar](https://github.com/antonvice/punkbar) and choose **Copy last dictation**.

The native recorder feeds **Nemotron 3.5 ASR Streaming 0.6B Q8_0** on Metal. Unsloth Studio provides a fallback. [SelfDive](https://github.com/antonvice/selfdive) uses the same audio pipeline when you explicitly start a Live session.

**Other engines** · Set a local OpenAI-compatible transcription server with [speech-server.json](https://github.com/antonvice/selflayer/blob/main/docs/providers.md#dictation). Speech and chat settings are independent.

**Development** · Run `swift test --package-path native`, `cargo test --manifest-path src-tauri/nemotron-sidecar/Cargo.toml` or `python3 -B -m unittest discover -s tests`.

## Run together

[Install Selflayer](https://github.com/antonvice/selflayer/blob/main/docs/getting-started.md) once for the menu bar app, permissions and all three components. This is a source component. The host ships a [pinned copy](https://github.com/antonvice/selflayer/blob/main/docs/components.md) and handles integration.

[Blazer](https://github.com/antonvice/blazer) is the preferred local inference engine for Selflayer. [Start the server](https://github.com/antonvice/selflayer/blob/main/docs/providers.md) for chat and planning. Blazer speech support is planned. Dictation still uses Nemotron by default.
