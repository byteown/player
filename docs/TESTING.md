# Проверки

## Исправления воспроизведения, обложек, громкости и UX «Коллекции» · 17 декабря 2026

Windows x64. Автоматические проверки Rust после финальных правок:

- `cargo fmt --all --check`, `cargo check --workspace --locked`, `cargo check -p player-services --no-default-features --locked`, `cargo check -p player-gui --no-default-features --locked` и `cargo clippy --workspace --all-targets --locked -- -D warnings` прошли без замечаний.
- `cargo test --workspace --locked`: 95 тестов пройдено (0 провалено, 0 пропущено), включая тесты перцептивной кривой громкости (`player-core`, `player-services`), проверки `country_restrictions_and_alternative_uri_resolve_cleanly`, разбора строковых/поддоменных обложек Яндекса и `ShortTrack.album_id`, дедупликации `prefetch` в `yandex::playback` и AVIF/fallback в `remote_cover`.
- `cargo test -p player-services --all-features --locked`: 32 теста пройдено (28 unit + 4 `catalog`).
- `cargo build --workspace --locked`: debug-сборка workspace прошла успешно.

Ограничения среды: на этой машине Windows не установлен `node.exe`, поэтому `node --check`, `node --test scripts/*.test.mjs` и `node scripts/windows-smoke.mjs` не запускались и требуют повторения на хосте с Node.js; ручная проверка на реальных аккаунтах Spotify и Яндекс Музыки (время старта, обложки, воспроизведение Spotify, громкость на слух и интерфейс) остаётся за владельцем.

## Исправления сессий macOS, импорта Spotify, обложек и скорости Яндекс Музыки · 17 декабря 2026

macOS arm64. Все автоматические проверки прошли после финальных правок:

- `cargo fmt --all --check`, `cargo check --workspace --locked`, `cargo check -p player-services --no-default-features --locked`, `cargo check -p player-gui --no-default-features --locked` и `cargo clippy --workspace --all-targets --locked -- -D warnings` прошли без замечаний.
- `cargo test --workspace --locked`: 91 тест пройден (включая новый тест Keychain в `session_vault::macos` и тесты `client::tests` на macOS), 1 тест MPRIS пропущен (требует изолированной сессии D-Bus).
- `cargo test -p player-services --all-features --locked`: 29 тестов пройдено (добавлены проверки пустой финальной страницы, сохранения доступных треков при недоступных соседях, разбора JSON-контекста Spotify, нормализации URL обложек Яндекса и лимитов/TTL кэша прямых ссылок).
- `node --check player-gui/ui/*.js scripts/*.mjs` и `node --test scripts/*.test.mjs`: 24 из 24 пройдено (добавлены проверки `remote_cover` fallback и обработки push-событий в видимом окне).

Живая проверка на реальных аккаунтах Spotify и Яндекс Музыки (перезапуск приложения с сохранением сессии, импорт лайков Spotify, отображение обложек Яндекса и замер времени старта в реальном WebView) остаётся ручной проверкой владельца.

## Импорт, запуск и обложки · 17 декабря 2026

macOS arm64, код `0fb851c`. Ранее описанные проверки YouTube относятся к старым версиям.

- Прошли `cargo fmt --all --check`, `cargo check --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo build --workspace --locked` и `cargo build --release --locked -p player-gui --features custom-protocol`.
- `cargo test --workspace --locked` прошёл с 83 успешными тестами. Один тест MPRIS пропущен, ему нужна отдельная сессия D-Bus. В отдельном запуске `cargo test -p player-services --all-features --locked` прошли 26 тестов. Проверены также конфигурации без стандартных возможностей и `sh scripts/test-server-ops.sh` на изолированной базе.
- Проверены заголовки Spotify, отказ при потерянных метаданных, повтор с первой страницы и смена аккаунта. Тест MP3 удерживает продолжение потока до декодирования и перемотки первых кадров. Отдельно проверены отмена, обрыв и превышение размера.
- `node --check` прошёл для каждого файла интерфейса и скриптов MJS, `node --test scripts/*.test.mjs` прошёл 23 из 23. Проверены запасные обложки, смена локального трека при незавершённом чтении картинки, старые источники и порядок очереди. В одном прогоне Node.js на 100, 1 000, 10 000 и 50 000 строках поиск с сортировкой по названию занял соответственно 0, 0, 4 и 15 мс с округлением до миллисекунд.
- В Chrome с изолированным профилем, тестовым IPC и локальной картинкой проверены загрузка обложки, две карточки подключений и исключение старого источника из смешанной записи. При ширине 360 и 375 пикселей и высоте 480 пикселей ширина документа совпала с шириной окна.

На Windows повторить `node scripts/windows-smoke.mjs --layout --queue --media`. Проверка очереди в этом скрипте воспроизводит два локальных WAV. На реальных аккаунтах проверить полный импорт Spotify, повтор после перезапуска, обложки с CDN, время до первого звука MP3 Яндекс Музыки, перемотку, отмену и переходы между сервисами и файлом. Эти проверки, как и новый прогон WebKitGTK, остаются открытыми.

## Исходная версия · 14 декабря 2026

Windows 10 Pro, Rust 1.100.1 MSVC x64, исходная ревизия `a570cb6`. Длительности одного запуска включают работу Cargo с локальным кешем.

| Проверка | Результат |
|---|---|
| `cargo fmt --all --check` | Прошла за 0,8 с |
| `cargo check --workspace --locked` | Прошла за 30,8 с |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Прошла за 16,7 с |
| `cargo test --workspace --locked` | 15 тестов прошли за 61,7 с со сборкой |
| `cargo build --workspace --locked` | Прошла за 39,1 с |
| `cargo build --release --locked -p player-gui --features custom-protocol` | Прошла за 192,2 с |
| `node --check` для app.js и playback.js | Оба файла прошли |
| GUI и аудиовывод Windows | Ранее проверены по [журналу](history.md). Новая ручная проверка учитывается отдельно. |
| Реальные музыкальные аккаунты и установка | Требуются интеграционные проверки. |

## Методика

- Автоматически запускаем перечисленные команды для соответствующего этапа. Сервер запускаем на loopback с тестовой базой. Для GUI задаём отдельный путь `PLAYER_GUI_GUEST_DB` и тестовый адрес `PLAYER_GUI_SERVER_URL`.
- Проверяем сохранность старых данных копией схемы с синтетическими строками. При эмуляции потери ответа он отбрасывается после успешного коммита на сервере. Проверяем состояние повторным открытием базы.
- Выделяем отдельные сценарии ручной проверки Windows, тестовых адаптеров и настоящего аккаунта. Тестовый адаптер не подтверждает работоспособность сервиса.
- Для полноформатных сервисов вручную проверяем разрешённый трек, его состояние, переход в конец и следующий источник. Ошибка авторизации и ограничение контента должны быть различимы.
- Производительность сравниваем по [исходной методике](gui-performance.md) на 100, 1 000, 10 000 и 50 000 строках. Указываем платформу, сборку, сценарий, числа запусков и размер используемой библиотеки.

Для проверки окна Windows соберите workspace и из корня проекта выполните `node scripts/windows-smoke.mjs` с Node.js 24. Скрипт запускает Player Server на свободном loopback-порту, отдельный профиль WebView2 и временные базы. Проверяется вход, тестовый импорт через Player Server, представление библиотеки, сортировка, настройки Spotify, узкое окно и выход. Используются синтетические записи и отдельное пространство Credential Manager.

## M1.1

На Windows прошли cargo check, 17 тестов workspace и Clippy с запретом предупреждений. Новые тесты покрывают двусторонний JSON v1, старые ID, имена сервисов в SQLite и недопустимые изменения.

## M1.2

Все 8 тестов player-library и Clippy прошли на Windows. Регрессия с двумя длительностями одного ISRC и третьим источником без ISRC покрыта тестом.

## M1.3

На Windows прошли cargo check, 27 тестов workspace, fmt и Clippy. Проверены старые базы, повторное открытие, откат DDL, разделение собственного и импортированного лайка.

## M2.1

Прошли два целевых Windows-теста с Credential Manager и локальным HTTP: восстановление, истечение, удалённый отзыв и выход. Прошли cargo check, Clippy и node --check для M2.1.

## M2.2

На Windows прошли cargo check, Clippy, 32 теста workspace и проверка синтаксиса JS. Тест симулирует потерю сети, перезапуск, повтор неизменённого пакета и более позднюю правку другого устройства.

## M2.3

На Windows прошли cargo check, Clippy, сборка workspace, 33 теста и проверка синтаксиса JS. Тесты покрывают синхронизацию сортировки между сессиями, изоляцию аккаунтов и гостевое сохранение.

## M3

Прошли сборка, три контрактных теста player-services и Clippy. Контрактные тесты используют фикстуру каталога и не требуют действующего аккаунта.

## M4.1

Windows: 42 теста workspace с нативной возможностью Spotify, cargo check, Clippy, сборка и синтаксис JavaScript прошли. Проверку окна WebView2 выполнили с синтетическим импортом, входом, сортировкой, узким окном и выходом.

## M5.1

Windows, 14 декабря 2026. С флагами `--features player-gui/spotify-playback,player-gui/yandex-playback` прошли check, строгий Clippy, 47 тестов workspace и сборка. Проверены форматирование и синтаксис JS. `node scripts/windows-smoke.mjs` проверил вход, синтетическую библиотеку, сортировку, обе карточки без Client ID, узкое окно и выход в WebView2.

Фикстуры покрывают порядок ID, метаданные и версию трека, ограничение адресов CDN и чтение последовательного WAV. Реальная выдача MP3, поведение при истечении авторизации и полный вывод с аккаунта не проверены.

## M6.1

На Windows прошли cargo fmt, check, строгий Clippy, 50 тестов workspace, сборка с обоими нативными проигрывателями, node --check и WebView2 с тремя карточками подключений без OAuth-конфигурации. Фикстуры YouTube проверяют права, PKCE, неполные и изменившиеся страницы, повтор ID, фильтрацию после сопоставления метаданных и запрет встраивания. Импорт из действующего аккаунта не проверен.

## M6.2

Windows. Прошли сборка, check, fmt, строгий Clippy, 50 тестов workspace, проверки JS и WebView2. Два теста с имитацией SDK проверили границы сообщений между окнами, состояние, ограничение встраивания и паузу.

В реальном WebView2 с временным профилем и выключенным звуком проверены публичные видео. Во время параллельной линковки один запуск превысил время ожидания. После линковки плеер показал движение позиции и паузу на видео M7lc1UVf-VE длительностью 1344 с. Для `node scripts/windows-smoke.mjs --youtube --to-end` выбран короткий jNQXAC9IVRw. Пауза подтверждена на 1,28 с, после продолжения получено естественное окончание на 19,02 с. Это не проверка слышимого звука или полного музыкального трека с аккаунта. Реальный запрет встраивания пока не проверен.

## M7.1

Windows. Прошли 53 теста Rust, в том числе чтение старого снимка, сохранение импорта после снятия собственного лайка, локальная изоляция скрытия, откат и перезапуск. В WebView2 проверены объединение двух синтетических источников, выбор второго, альбом и длительность, добавление и снятие собственного лайка, скрытие и восстановление. Повторный GET подтвердил сохранность всех трёх импортированных источников. Реальные изображения CDN не проверялись.

`node --test scripts/recordings.test.mjs` проверяет гостевые записи, выбор источника и размеры 100 / 1000 / 10 000 / 50 000. На 50 000 строк в одном запуске Node подготовка данных заняла 153 мс, поиск с сортировкой по названию 22 мс, сортировка по длительности 31 мс. До подготовки поискового текста при загрузке поиск занимал 158 мс. Измерения не включают IPC, SQLite, DOM и рендеринг WebView2. Они не закрывают M11.

## M7.2

Сборка Windows и строгий Clippy прошли. Проверка WebView2 добавила две записи, проверила вставку следующей, изменение порядка, удаление и очистку очереди при выходе. Четыре автоматических теста `node --test scripts/queue.test.mjs` проверяют повторы, перестановки, одинаковые треки, запасной источник, повторное событие окончания, отмену и конечное поведение при ошибках. Адаптеры в этих тестах имитируются.

## M8.1

Windows. Прошли 54 теста Rust, 10 тестов JS, check, строгий Clippy и сборка. Проверены повторное открытие SQLite, проверка области доступа к пути, пропавший файл, перемешанный порядок, режим, позиция и восстановление очереди при повторном входе в WebView2.

`node scripts/windows-smoke.mjs --mixed` создаёт отдельную БД и трёхсекундный WAV с нулевыми отсчётами. Тест регистрирует файл в тестовой базе вместо взаимодействия с диалогом. Позиция реально двигалась у всех трёх элементов WAV → YouTube jNQXAC9IVRw → WAV. Переходы автоматические, видео доиграло до конца. Тест не подтверждает слышимый звук, точность перемотки на всех провайдерах и четыре реальных источника.

## M8.2

Собранный Player в WebView2 прошёл `node scripts/windows-smoke.mjs --mixed --media`. Проверены регистрация SMTC и публикация состояния в Windows, обработчик паузы и продолжения на локальном WAV, затем автоматические переходы на YouTube и обратно. Нажатия вызваны через обработчик интерфейса. Физическая клавиатура и фоновый ввод не проверены. Отдельно проверены таблица соответствия системных событий и JS-фильтрация неподдерживаемых команд.

## M9.1

В общем прогоне прошли 56 тестов Rust и 15 тестов JS, сборка, check и строгий Clippy. Включены тесты отбора доступных видео, двух режимов ранжирования, временных реакций и управления потоком на фикстуре. Проверка WebView2 `node scripts/windows-smoke.mjs --flow --screens` подтверждает сохранность обычной очереди при отсутствии выдачи, отдельный запуск плейлиста и ограниченный пропуск недоступных подключений. Реальных рекомендаций из аккаунтов пока нет.

## M10

В Windows выполнены проверки синтаксиса JS, сборка с обоими флагами воспроизведения и `node scripts/windows-smoke.mjs --layout --screens --measure --flow --mixed --media`. Просмотрены снимки входа, регистрации, библиотеки, очереди, настроек, подключений и плеера. На 360×480, 800×600 и 1440×900 проверены длинные названия, отсутствие горизонтального переполнения рабочей области и положение панели. Проверены Ctrl+K, границы верхней навигации и очистка старой ошибки на 375×720 при переходах WAV → публичный YouTube → WAV. Размеры задавались через эмуляцию области просмотра WebView2.

Отдельно `node scripts/windows-smoke.mjs --offline --screens` завершает изолированный сервер, проверяет статус офлайн и обе записи из кеша, затем запускает его снова на той же тестовой базе и проверяет восстановление связи. Реальные подписки не задействованы.

## M11 · Отрисовка

Прошли 16 тестов Node, сборка с флагами и `node scripts/windows-smoke.mjs --layout --screens --measure --flow --offline`. После замеров проверены выбор, постановка в очередь и перемещение записей при повторном использовании строк. [Методика и результаты](gui-performance.md).

## M11 · Синхронизация

Пройдены check всех целей, Clippy с запретом предупреждений, 56 тестов Rust и WebView2 с отключением сервера, потоком и WAV → YouTube → WAV. Проверены совпадение и расхождение ревизий, неверный заголовок, отсутствие авторизации, разные аккаунты, сохранение операций после потери ответа. `node scripts/measure-sync.mjs` выполнен с debug и с `--release`.

## M11 · Итог

Прошли fmt, check, строгий Clippy, 56 тестов Rust с обоими флагами, 16 тестов Node и проверка синтаксиса JS. В debug выполнены `node scripts/windows-smoke.mjs --soak` и после ограничения загрузки обложек `node scripts/windows-smoke.mjs --layout --offline --measure --flow --mixed --media`. При первой отладке замера запуска один тестовый процесс остался после закрытия окна и был остановлен. Скрипт обновляет данные окна перед закрытием, проверяет выход и завершает только собственный процесс при тайм-ауте. Повторные шесть запусков debug и шесть release закрылись штатно.

Для повторения из корня на Windows с PowerShell 7.4+ и Node 24 выполните

```powershell
cargo build --release --locked -p player-server
cargo build --release --locked -p player-gui --features custom-protocol,spotify-playback,yandex-playback
pwsh -NoProfile -File scripts/measure-startup.ps1
node scripts/measure-sync.mjs --release
node scripts/windows-smoke.mjs --release --measure --offline --layout --flow
```

[Результаты и ограничения](gui-performance.md). Установка Windows и авторизация в музыкальных сервисах в M11 не проверялись.

## M12

14 декабря 2026, Windows x64, Tauri CLI 2.13.1, WiX 3.14.1. Для сборки нужны Rust MSVC, Node.js 24 и CLI. В PowerShell из корня проекта с установленным @tauri-apps/cli указанной версии выполнить следующие команды.

```powershell
cargo build --release --locked -p player-server
Push-Location player-gui
npx --no-install tauri build --ci --bundles msi --features spotify-playback,yandex-playback -- --locked
Pop-Location
$msi = 'target/release/bundle/msi/Player_0.1.0_x64_ru-RU.msi'
Get-FileHash $msi
Get-AuthenticodeSignature $msi
```

В этом прогоне CLI запускался через node ../target/m12-cli/node_modules/@tauri-apps/cli/tauri.js из player-gui. После сборки EXE служба Windows Installer была недоступна для ICE в песочнице. С доступом к службе прошла команда `bundle --bundles msi --features spotify-playback,yandex-playback`. Повторная обработка EXE дала предупреждение о маркере __TAURI_BUNDLE_TYPE. Обновление не проверено. Пакет без подписи, 11 948 032 байта, SHA-256 `69F48B31A6336C9958EA7B7261A4C7FB930500AC603ED890D370B2DC9899E5F1` только для этого экземпляра.

Для собственной локальной сборки извлечь файлы в новый каталог без запуска msiexec. Проверить имена, каталоги и SHA-256 перед запуском. WiX Dark предупредил о неполной декомпиляции событий диалогов (DARK1059). Мастер требует отдельной проверки.

```powershell
& target/.tauri/WixTools-3.14.1/dark.exe -nologo -x target/m12-inspect $msi -o target/m12-inspect.wxs
if ($LASTEXITCODE) { throw 'WiX Dark' }
[xml]$wix = Get-Content target/m12-inspect.wxs -Raw
$root = New-Item -ItemType Directory target/m12-app
New-Item -ItemType Directory "$root/youtube-frame"
foreach ($file in $wix.GetElementsByTagName('File')) {
    $relative = switch ($file.ParentNode.ParentNode.Name) {
        'Player' { $file.Name }
        'youtube-frame' { "youtube-frame/" + $file.Name }
        default { throw 'Unexpected directory' }
    }
    if ((Get-FileHash $file.Source).Hash -ne (Get-FileHash "target/release/$relative").Hash) { throw $relative }
    Copy-Item -LiteralPath $file.Source -Destination "$root/$relative"
}
node scripts/windows-smoke.mjs --release --gui=target/m12-app/player-gui.exe --offline --flow --wav --guest --restart
```

Совпали EXE, DLL, три ресурса youtube-frame и отдельно иконка. Автоматически в WebView2 прошли тестовый вход, группировка импортов, лайки и скрытие, сортировка, настройки подключений без OAuth, узкое окно, остановка и возврат тестового сервера, восстановление сессии и очереди после завершения процесса, пустая выдача потока, WAV до события finished, выход и пустая библиотека и очередь гостя. Путь WAV внесён в тестовую SQLite вместо системного диалога. Смешанная очередь и реальные подключения на этом MSI не проверены.

Прошли fmt, check, строгий Clippy, сборка workspace, node --check для app.js, playback.js и windows-smoke.mjs. Тестам сессий требуется доступ к Credential Manager. После единичной ошибки Unavailable при выходе прошли все 54 теста workspace последовательно и повторно в обычном режиме.

### Повторная проверка клиента из MSI

Выполнена команда `node scripts/windows-smoke.mjs --release --gui=target/m12-app/player-gui.exe --register --offline --restart --flow --wav --guest --mixed --media`. Проверены регистрация через форму, вход вторым аккаунтом, остановка сервера, новый лайк без сети, перезапуск клиента и подтверждение лайка отдельным HTTP-запросом после восстановления сервера. Пройдены WAV → публичный YouTube → WAV, пауза и продолжение через обработчик медиакоманд, гостевой WAV и восстановление гостевой очереди без автозапуска. Файлы зарегистрированы тестовой фикстурой. Повторно прошли 16 тестов Node. Не проверены установка через мастер, системный диалог открытия, физическая клавиша и музыкальные подписки.

## M13 · Сессии

14 декабря 2026, Ubuntu 24.04 x86_64 в WSLg, Rust 1.100.1. Прошли `cargo build --workspace --locked` и 54 теста `cargo test --workspace --locked -- --include-ignored --test-threads=1` с отдельными HOME, XDG и сеансовой шиной dbus-run-session с временным gnome-keyring-daemon. Включены четыре проверки Secret Service, которые по умолчанию пропускаются вне изолированной среды. Проверены бинарная запись, замена, разделение областей, удаление, рестарт, истечение, 401 и потеря ответа. На Windows пройдены fmt, check, строгий Clippy и тесты с флагами обоих адаптеров.

### M13 · Подготовка DEB

16 декабря 2026, macOS arm64, Rust 1.100.1. Прошли fmt, check, строгий Clippy, 50 тестов и сборка workspace с lock-файлом, 16 тестов Node. Объединённая конфигурация Linux прошла проверку по JSON Schema Tauri 2. С подставными dpkg, dpkg-deb и desktop-file-validate скрипт принял фикстуру и отклонил отсутствие libsecret-tools и несовпадение бинарника. Реальные [сборка, распаковка и установка](linux.md) ожидают Ubuntu.

### M13 · MPRIS

16 декабря 2026 на macOS arm64 прошли fmt, check, строгий Clippy, сборки workspace и release GUI с custom-protocol, 51 тест Rust с отдельным dbus-daemon 1.14.10 и 18 тестов Node. Для повторения теста транспорта без пользовательской шины выполните

```sh
dbus-run-session -- cargo test --locked -p player-gui --lib media_keys -- --include-ignored
node --test scripts/media-keys.test.mjs
```

Два подключения к шине проверяют чтение названия и статуса, смену идентификатора, фильтрацию команд, отсутствие ложных изменений до подтверждения плеером, отказ OpenUri и отключение. Канал Tauri в тесте принимает команды без окна и звука. В Node проверены резервные клавиши, повтор после ошибки и переход на YouTube при незавершённой публикации. Реальная клавиатура, WebKitGTK и Windows SMTC после изменения общего JS требуют проверки.

### M13 · Установка DEB arm64

16 декабря 2026 на macOS arm64 запущена одноразовая Ubuntu 24.04.5 arm64 через Lima VZ с 5 vCPU и 7 ГиБ памяти, без общих каталогов. Rust 1.100.1, Node.js 24.24.0, Tauri CLI 2.13.1. Сборка из player-gui с `tauri build --ci --bundles deb -- --locked` без экспериментальных флагов.

В первом DEB сравнение с бинарником из target/release выявило замену трёх байтов в метке Tauri. Скрипт `scripts/check-linux-deb.sh` проверяет единственный исходный маркер `__TAURI_BUNDLE_TYPE_VAR_UNK`, подставляет DEB в копию в памяти и требует полного совпадения. Пройдены проверка реального пакета и отрицательный тест с добавленным байтом. Проверены зависимости, desktop-file-validate, иконка и три ресурса youtube-frame. Пройдены установка через apt, повторная установка через dpkg, сверка установленного ELF с извлечённым и dpkg -V.

### M13 · Звук и сессия Linux

С `scripts/test-linux-session.sh` на Ubuntu arm64 прошли 55 тестов workspace, включая Secret Service и MPRIS на отдельной шине. Пройдены fmt, check, строгий Clippy, сборка workspace, проверка player-gui с обоими флагами воспроизведения и 15 тестов player-services с spotify-playback, yandex-playback и youtube. Тестовые адаптеры не подтверждают вход или звук по подписке. На macOS arm64 прошли fmt, check, строгий Clippy, 51 тест на отдельной шине и сборки workspace и release GUI.

На установленном клиенте проверены открытие WAV через портал GTK, состояние playing с положительной позицией, пауза и продолжение из playerctl, естественное окончание и восстановление очереди без автозапуска. У виртуального приёмника PulseAudio через pactl проверено имя клиента CPAL с PID плеера. На первых двух отрезках по 20 переходов прямое переоткрытие занимало по 102 с. После повторного использования потока получены 62 и 61 с. На машине нет физического аудиовыхода.

### M13 · Фоновое переключение

В Ubuntu 24.04.5 arm64 через WebKitWebDriver на Xvfb воспроизведено зависание очереди после скрытия окна. При повторной проверке с каналом уведомлений выбрали WAV через GTK, поставили на паузу через MPRIS, скрыли окно, подтвердили document.hidden, продолжили через playerctl и дождались playing второго вхождения до возврата окна. После перезапуска не было автозапуска. Проверка Node исключает повторные одновременные запросы и вмешательство в YouTube. Windows после изменения общего кода не запускалась.

### M13 · Итоговый DEB 0.1.0 arm64

16 декабря 2026. Локальный неподписанный `target/release/bundle/deb/Player_0.1.0_arm64.deb` занимает 10 548 024 байта. SHA-256 конкретного файла `61da46d36d86308025384b66a3e06eab28d89b774431748ce5af0a212c8d7fbd`. Базовая сборка без spotify-playback и yandex-playback.

На установленном клиенте прошёл [сценарий Linux](linux.md#автоматические-проверки) с параметрами `--gui=/usr/bin/player-gui --null-output --background --layout --measure`. Включены регистрация в форме, остановка сервера, добавление трека в офлайне, перезапуск, подтверждение записи вторым HTTP-входом, выход, пустая гостевая очередь и библиотека, Ctrl+K, длинное название в 800×600 и 360×480, GTK, playerctl, переход к следующему WAV в скрытом окне и перезапуск гостя. Проверены удаление, установка с нуля, повтор сценария без замеров и повторное удаление с отсутствием бинарника и ярлыка. В Xvfb портал GTK сообщал о привязке к родительскому окну и WIDGET_REALIZED_FOR_EVENT при закрытии диалога. Выбор файла и воспроизведение прошли. Проверку поведения окна на физическом рабочем столе оставляем открытой.

Пройдены 20 тестов Node на Ubuntu и macOS, синтаксис JS, повторные проверки Rust из раздела о звуке. [Замеры библиотеки, синхронизации и 100 воспроизведений](gui-performance.md) разделяют сборки и условия. Обновлённая общая WAV-фикстура проверена в Node и Linux. Повторный запуск WebView2 и физические медиакнопки ещё нужны.

## M16 · Эксплуатация сервера

16 декабря 2026, macOS arm64, Rust 1.100.1. Прошли `cargo fmt --all --check`, `cargo check --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, 17 тестов `player-server` (включая лимиты частоты и серий ошибок входа с `Retry-After`, проверку `X-Real-IP`, защитные заголовки, горячий `backup`, `check`, `restore` со старой схемой и отклонением повреждённой копии, `prune` и `revoke-sessions`), тесты `player-library` и `player-core`, а также сборки `player-server` в debug и release.

Сценарий `scripts/test-server-ops.sh` (выполнен на loopback вне песочницы с одноразовой базой) проверил на собранном бинарнике миграцию `0 → 3` и повторный `migrate`, ответ `/health` `204` с пятью заголовками, регистрацию и запись лайка, горячее резервирование `backup` во время работы сервера и read-only `check`, отзыв сессий (`401`), завершение по `SIGTERM` с `checkpoint_ok: true`, отказ `restore` без `--force` и восстановление с `--force`, сохранность данных и сессии после перезапуска, блокировку `429` после серии ошибок входа, `prune` и аудит JSONL-логов на валидность и отсутствие пароля и токена. Реальное развёртывание на VPS, TLS-сертификаты и нагрузка через Nginx остаются открытыми до доступа от владельца.

## Доработки настольного клиента · 16 декабря 2026

16 декабря 2026, macOS arm64, Rust 1.100.1. Прошли `cargo fmt --all --check`, `cargo check --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, модульные тесты `player-gui` (включая HTTP-обработчик `youtube_frame` — отдачу только трёх ресурсов с CSP/Referrer-Policy, `HEAD`, `404`/`405`/`400` — и `server_config` — нормализацию HTTPS/loopback HTTP, сохранение `server.json` и блокировку при `PLAYER_GUI_SERVER_URL`), тесты `player-server`, `player-library`, `player-core` и сборка `player-gui` в debug и release (`custom-protocol`). Node.js в текущей среде macOS отсутствует, поэтому `scripts/youtube-frame.test.mjs`, WebKitGTK/WebView2 и физические проверки на Windows/Linux в этом прогоне не запускались.

## Интеграции Spotify, Яндекс Музыки и YouTube · 16 декабря 2026

16 декабря 2026, macOS arm64, Rust 1.100.1. Прошли `cargo fmt --all --check`, `cargo check --workspace --locked`, `cargo clippy` с `-D warnings` для workspace, `player-services --features spotify-playback,yandex-playback,youtube` и `player-gui --features spotify-playback,yandex-playback`, сборка `player-gui --features spotify-playback,yandex-playback`, 17 тестов `player-services` (включая `track: null` и моно-сведение Spotify, регистронезависимый MIME и проверки CDN Яндекс Музыки, нормализацию `- Topic` / `— тема` в YouTube), 14 модульных тестов `player-gui --lib` (включая `provider_config`, `audio::service_tests` и `music.youtube.com` в `links`; 1 тест D-Bus `media_keys` пропущен по умолчанию) и тесты `player-server` (17), `player-library` (11) и `player-core` (6). Реальные аккаунты и воспроизведение по подпискам (M4.2, M5.2, M6.3) не проверялись.

## Исправления интерфейса, паролей и прямого входа · 16 декабря 2026

16 декабря 2026, macOS arm64, Rust 1.100.1. Прошли `cargo fmt --all`, `cargo check --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p player-gui --features spotify-playback,yandex-playback --all-targets -- -D warnings`, сборка `player-gui --features spotify-playback,yandex-playback` и модульные/интеграционные наборы Rust:
- `player-server` (17 тестов): подтверждено отклонение паролей длиной 5 и 7 символов (`400 Bad Request`) и успешная регистрация/вход с паролем из 8 символов (`201 Created`).
- `player-services --all-features` (20 тестов: 17 unit + 3 catalog): добавлены проверки встроенного redirect `/login` для PKCE Spotify, разбора фрагмента `#access_token` Яндекс Музыки и валидации cookies / парсинга длительности / сборки треков YouTube Music через `ytmapi-rs`.
- `player-gui --lib` (15 пройдено, 1 D-Bus `mpris` тест пропущен по умолчанию) и `player-gui --lib --features spotify-playback,yandex-playback` (16 пройдено, 1 пропущен): добавлены проверки `auth_window` (`build_youtube_cookie_header` и разбор фрагментов Яндекс ID) и ограничение прав `player-gui/capabilities/default.json` только окном `main`.
- `player-library` (10 тестов: 2 unit + 2 protocol + 6 recordings; `sqlite` 0) и `player-core` (6 тестов).

Реальная интерактивная авторизация в аккаунтах Spotify, Яндекс Музыки и Google / YouTube Music, а также визуальная регрессия обновлённой панели плеера и диалога «Подключения» на Windows (WebView2) и Node-скрипты (в этой среде `node` не установлен) требуют ручной/целевой проверки на настольной ОС с аккаунтами.

## Исправления входов в браузер, Яндекс Музыки, синхронизации сервисов и громкости · 16 декабря 2026

16 декабря 2026, macOS arm64, Rust 1.100.1. Прошли:
- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`
- `cargo clippy -p player-services --all-features --all-targets --locked -- -D warnings`
- `cargo check -p player-gui --no-default-features --locked`
- `cargo test --workspace --locked`: 77 пройдено, 1 пропущен по умолчанию (D-Bus `mpris` в `player-gui`, macOS) на 17 наборах, включая:
  - `player-core`: 7 тестов (добавлен `decodes_and_seeks_in_memory_wave_buffer` для `PartDecoder::from_bytes`).
  - `player-gui --lib` (с `default = ["spotify-playback", "yandex-playback"]`): 16 пройдено, 1 пропущен (добавлены тесты `provider::tests` на однократный повтор при `409 Conflict`, определение смены ревизии и cooldown в `sync_connected_providers`).
- `cargo test -p player-services --all-features --locked`: 21 тест на 3 наборах (добавлены тесты на `parse_oauth_input`, hex `<ts>` / `get-aac` / `mds.yandex.net` / `music.yandex.ru` в `yandex::playback`, повторный `begin_connect` и 429 backoff в `spotify::tests`, а также `extract_cookie_header` для `Copy as cURL`, `Copy as fetch`, HTTP-заголовков и `__Secure-1PAPISID` / `__Secure-1PSID` в `youtube_music`).
- Синтаксис JS (`node --check player-gui/ui/*.js`): без ошибок.
- `node --test scripts/*.test.mjs`: 19 из 21 пройдено; 2 ранее существовавших теста в `scripts/youtube-frame.test.mjs` упали с `ReferenceError: URLSearchParams is not defined` в изолированном VM-контексте Node (не относятся к данным правкам).

Ручные проверки в реальном GUI на Windows/Linux, а также вход в реальные аккаунты Spotify, Яндекс Музыки и YouTube Music, воспроизведение потока Яндекс Музыки по подписке и сквозная проверка 60-секундной синхронизации между сервисами в живых аккаунтах остаются за владельцем.

## Исправления Spotify, Яндекс Музыки, YouTube, громкости и обложек · 16 декабря 2026

16 декабря 2026, macOS arm64, Rust 1.100.1, Node.js v26.15.0. Прошли:
- `cargo fmt --all --check`
- `cargo check --workspace --locked`, `cargo check -p player-services --no-default-features`, `cargo check -p player-services --all-features --locked`, `cargo check -p player-gui --no-default-features --locked`
- `cargo clippy --workspace --all-targets --locked -- -D warnings` и `cargo clippy -p player-services --all-features --all-targets --locked -- -D warnings`
- `cargo test --workspace --locked`: 82 пройдено, 1 пропущен по умолчанию (D-Bus `mpris` в `player-gui`, macOS) на 17 наборах (включая `decodes_in_memory_buffer_even_with_mismatched_extension_hint` в `player-core`, `spotify_tls_initializes_under_unified_features` в `player-gui` и новые тесты `yandex::playback` и `spotify::playback`).
- `cargo test -p player-services --all-features --locked`: 24 пройдено на 3 наборах.
- `node --check player-gui/ui/*.js player-gui/youtube-frame/frame.js`: без ошибок.
- `node --test scripts/*.test.mjs`: 24 из 24 пройдено (включая `audio-only` режим и `desiredVolume` в `scripts/youtube-frame.test.mjs`, а также сохранение громкости без отмены загрузки в `scripts/playback-events.test.mjs`).

Живой вход в Spotify/Яндекс Музыку/YouTube Music, воспроизведение по реальным подпискам и рендер обложек/IFrame в WebView2 на Windows и WebKitGTK на Linux требуют ручной проверки на целевых ОС.
