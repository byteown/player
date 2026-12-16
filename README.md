# Audio player

Rust audio player for personal use. The desktop app plays local files and provides a Liked Songs playlist that can be stored on the device or synced through an account. The CLI plays local files, opens service links and lists videos from public YouTube playlists.

```sh
cargo build --locked
cargo run --locked -p player-gui
cargo run -p player-bin -- "audio.mp3" "next.flac"
cargo run -p player-bin -- --open "https://music.yandex.ru/"
```

- [Windows x64 installation and first launch](docs/windows.md)
- [Linux DEB build and installation checks](docs/linux.md)
- [Setup, commands and checks](docs/development.md)
- [Account sync server and deployment](docs/server.md)
- [Platform and service roadmap](docs/roadmap.md)
- [Recommendations design discussion](docs/recommendations.md)
- [Development history](docs/history.md)
- [Implementation plan](docs/IMPLEMENTATION_PLAN.md) · [Current progress](docs/PROGRESS.md) · [Test results](docs/TESTING.md)
