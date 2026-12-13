# Audio player

Rust audio player. The desktop CLI plays local files and opens Spotify, Yandex Music and YouTube links through the system URL handler. It can also list videos from public YouTube playlists.

```sh
cargo build --locked
cargo run -p player-bin -- "audio.mp3" "next.flac"
cargo run -p player-bin -- --open "https://music.yandex.ru/"
```

- [Setup, commands and checks](docs/development.md)
- [Platform and service roadmap](docs/roadmap.md)
- [Development history](docs/history.md)
