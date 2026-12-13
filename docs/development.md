# Разработка

`player-core` читает локальные файлы через Symphonia, декодирует их в отдельном потоке и передаёт аудио в CPAL через кольцевой буфер rtrb. `Queue` хранит пути к файлам и позицию в очереди. `player-bin` обрабатывает команды пользователя, переключает файлы и запускает команды сервисов.

`player-server` предоставляет вход по логину и паролю и API для общей библиотеки «Лайкнутые». [Запуск сервера и протокол синхронизации](server.md)

## Сборка и проверки

Установите стабильный Rust через rustup. На Windows нужны MSVC Build Tools с компонентом Desktop development with C++. На Debian и Ubuntu для сборки установите `build-essential`, `pkg-config` и `libasound2-dev`. В среде без аудиоустройства можно выполнить тесты и команды сервисов. Для открытия ссылок на Linux нужен рабочий системный обработчик HTTPS, например `xdg-open`.

```sh
cargo build --workspace --locked
cargo fmt --all --check
cargo test --workspace --locked
```

Для ручной проверки проиграйте два локальных файла с частотой дискретизации и числом каналов, совпадающими с настройками устройства вывода. Нажмите Enter после команды. `P` ставит на паузу, `W` и `S` меняют громкость, `F` и `B` перематывают на 10 секунд, `I` показывает позицию, `/` и `.` переключают файлы, `Q` завершает работу. После окончания первого файла должен автоматически начаться второй.

```sh
cargo run -p player-bin -- "audio.mp3" "next.flac"
```

Новые коммиты используют принятую в репозитории форму `тип(область): короткое описание` на английском. Примеры — `feat(cli):` для команд и `fix(core):` для исправлений ядра. При завершении этапа добавляйте датированную запись в [журнал](history.md), а при изменении приоритетов обновляйте [план](roadmap.md).

## Spotify, Яндекс Музыка и YouTube

`--open` принимает одну HTTPS-ссылку на поддерживаемый сервис. Команда передаёт ссылку операционной системе, которая выбирает браузер или приложение. Доступ к контенту определяется аккаунтом и условиями сервиса.

```sh
cargo run -p player-bin -- --open "https://open.spotify.com/"
cargo run -p player-bin -- --open "https://music.yandex.ru/"
cargo run -p player-bin -- --open "https://www.youtube.com/"
```

Для `--youtube-playlist` включите YouTube Data API v3 в проекте Google Cloud и создайте ключ, ограниченный этим API. Команда получает названия и ссылки из всех страниц публичного плейлиста или плейлиста с доступом по ссылке. Подойдут ссылки на плейлист или видео с параметром `list`. Ключ передаётся в переменной окружения текущей сессии. [Инструкция Google по авторизации](https://developers.google.com/youtube/data/guides/authentication) · [YouTube Data API playlistItems.list](https://developers.google.com/youtube/data/reference/rest/v3/playlistItems/list)

PowerShell

```powershell
$env:YOUTUBE_API_KEY = 'ваш-ключ'
cargo run -p player-bin -- --youtube-playlist 'https://www.youtube.com/playlist?list=ID'
```

Bash

```bash
export YOUTUBE_API_KEY='ваш-ключ'
cargo run -p player-bin -- --youtube-playlist 'https://www.youtube.com/playlist?list=ID'
```

Подставьте ID доступного плейлиста. Если API вернул 403, проверьте настройки ключа, квоту и доступность плейлиста. Для приватных плейлистов потребуется отдельная поддержка OAuth.
