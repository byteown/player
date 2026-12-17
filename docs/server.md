# Сервер аккаунтов и синхронизации

`player-server` хранит аккаунты приложения и «Лайкнутые» в SQLite. У каждого устройства своя сессия сроком до 30 дней. Пароли хешируются с Argon2id и случайной солью, в базе хранится хеш токена сессии. Пользователь может создать аккаунт из окна Player или через API. [OWASP Password Storage](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html)

## Локальный запуск

Запустите сервер и нажмите «Создать аккаунт» в окне Player. Логин регистронезависимый, длиной от 3 до 64 символов. Допустимы латинские буквы, цифры, точка, дефис и подчёркивание. Пароль должен содержать от 8 до 256 символов.

```sh
cargo run --locked -p player-server -- serve
```

Процесс слушает только loopback. По умолчанию адрес `127.0.0.1:8080`, файл базы `player-server.sqlite3` в рабочей директории. Параметры настраиваются через переменные окружения:

| Переменная | По умолчанию | Назначение |
| --- | --- | --- |
| `PLAYER_SERVER_ADDR` | `127.0.0.1:8080` | Адрес прослушивания (только loopback). |
| `PLAYER_SERVER_DB` | `player-server.sqlite3` | Путь к SQLite-базе сервера. |
| `PLAYER_SERVER_TRUST_PROXY` | `0` | Доверять заголовку `X-Real-IP` от локального обратного прокси (`1`/`true`). |
| `PLAYER_SERVER_AUTH_RATE_PER_MIN` | `20` | Лимит запросов `POST /v1/accounts` и `POST /v1/session` с одного IP в минуту. |
| `PLAYER_SERVER_API_RATE_PER_MIN` | `300` | Лимит остальных API-запросов (кроме `/health`) с одного IP в минуту. |
| `PLAYER_SERVER_LOGIN_FAILURE_LIMIT` | `10` | Порог неудачных попыток входа на один логин до временной блокировки `429`. |
| `PLAYER_SERVER_LOGIN_FAILURE_WINDOW_SECS` | `900` | Окно подсчёта неудачных попыток входа в секундах. |

Для создания аккаунта из консоли администратор может выполнить `cargo run --locked -p player-server -- create-user listener`. Команда запросит пароль дважды без отображения и должна использовать ту же базу.

## Эксплуатационные команды

Бинарник `player-server` предоставляет подкоманды обслуживания базы и сессий (используют `PLAYER_SERVER_DB`) и выводит результат в JSON:

- `player-server migrate` — применяет отложенные миграции SQLite и завершает WAL-журнал (`PRAGMA wal_checkpoint(TRUNCATE)`).
- `player-server check` — открывает базу в режиме только чтения, проверяет `PRAGMA integrity_check`, `PRAGMA foreign_key_check`, версию схемы и возвращает сводные счётчики без персональных данных.
- `player-server backup <dest>` — выполняет горячее резервное копирование работающей WAL-базы через `VACUUM INTO` во временный файл с правами `0600`, проверяет копию и атомарно публикует в `<dest>` без перезаписи существующего файла.
- `player-server restore <backup> [--force]` — проверяет резервную копию до замены, при необходимости мигрирует старую схему в промежуточной копии, требует остановленного сервера и `--force` для замены существующей базы и очищает устаревшие файлы `-wal`/`-shm`.
- `player-server prune` — удаляет истёкшие сессии и запускает `PRAGMA wal_checkpoint(PASSIVE); PRAGMA optimize;`.
- `player-server revoke-sessions <login>` — немедленно отзывает все активные сессии указанного аккаунта.

При `serve` сервер пишет структурированные JSONL-логи в `stderr` (метки времени UTC, `request_id`, метод, путь без строки запроса, статус, длительность и клиентский IP; пароли, токены, хеши и тела запросов не логируются), добавляет защитные заголовки (`Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `X-Request-Id`), обрабатывает `SIGINT` и `SIGTERM` с корректным закрытием и checkpoint WAL, а `GET /health` проверяет доступность и версию схемы SQLite (`204` при норме, `503` при сбое).

## Развёртывание на выделенном Linux-сервере

Готовые шаблоны лежат в каталоге [deploy/](../deploy): [юнит сервера](../deploy/player-server.service), [юнит резервного копирования](../deploy/player-server-backup.service), [таймер ежедневного бэкапа](../deploy/player-server-backup.timer) и [конфигурация Nginx](../deploy/nginx-player.conf). Соберите только сервер. Для Debian и Ubuntu нужны стабильный Rust и C-компилятор из `build-essential`. SQLite входит в сборку. Для внешнего доступа используйте домен с сертификатом HTTPS и обратный прокси.

```sh
cargo build --release --locked -p player-server
sudo install -m 0755 target/release/player-server /usr/local/bin/player-server
sudo useradd --system --no-create-home --shell /usr/sbin/nologin player-sync
sudo install -d -o player-sync -g player-sync -m 0700 /var/backups/player-sync
sudo install -m 0644 deploy/player-server.service /etc/systemd/system/player-server.service
sudo install -m 0644 deploy/player-server-backup.service /etc/systemd/system/player-server-backup.service
sudo install -m 0644 deploy/player-server-backup.timer /etc/systemd/system/player-server-backup.timer
```

Юнит [player-server.service](../deploy/player-server.service) перед запуском вызывает `player-server migrate`, включает `PLAYER_SERVER_TRUST_PROXY=1`, изолирует права процесса (`ProtectSystem=strict`, `NoNewPrivileges=true`, `UMask=0077`) и завершает сервер по `SIGTERM`.

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now player-server player-server-backup.timer
sudo -u player-sync env PLAYER_SERVER_DB=/var/lib/player-sync/player-server.sqlite3 \
  /usr/local/bin/player-server create-user listener
curl -fsS -o /dev/null http://127.0.0.1:8080/health
```

Конфигурация [deploy/nginx-player.conf](../deploy/nginx-player.conf) включает TLS 1.2/1.3, HSTS, редирект HTTP → HTTPS, передачу `X-Real-IP`, раздельные лимиты `player_auth` (10r/m) и `player_api` (300r/m), ограничение тела `2m` по умолчанию и увеличенный предел `64m` для `PUT /v2/imports`.

Проверьте конфигурацию командой `sudo nginx -t`, примените через `sudo systemctl reload nginx` и проверьте `https://music.example.com/health`. Клиенты используют HTTPS-адрес. Перед обновлением бинарника создайте резервную копию работающей базы (`player-server backup`), проверьте её (`PLAYER_SERVER_DB=... player-server check`), при откате остановите сервис (`sudo systemctl stop player-server`) и восстановите базу (`player-server restore <backup> --force`).

## API клиента

| Запрос | Результат |
| --- | --- |
| `POST /v1/accounts` | Принимает JSON с `login` и `password`. Создаёт аккаунт вместе с первой сессией в одной транзакции. Возвращает HTTP 201 с `token` и `expires_at`, 400 при неверном формате или 409 при конфликте логина. |
| `POST /v1/session` | Принимает JSON с `login` и `password`. Возвращает `token` и `expires_at` в секундах Unix. При неверных данных — 401. |
| `DELETE /v1/session` | Отзывает переданную сессию, возвращает 204. Другие устройства сохраняют доступ. |
| `GET /v1/likes` | Возвращает JSON-объект с `revision` и массивом `tracks`. |
| `POST /v2/likes/changes` | Принимает пакет изменений ла́йков и настроек, поддерживает заголовок `Idempotency-Key`. Для сортировки добавьте изменение вида `{"sort":"title"}`. |
| `GET /v2/likes` | Возвращает `revision`, `entries` с источниками, метаданными и происхождением лайка, `connections` и `settings`. |
| `GET /v2/sync` | Возвращает собственные лайки вместе с `settings` в одном снимке ревизии для локального кеша. |
| `PUT /v2/imports` | Принимает `base_revision`, `connection` и полный массив `tracks`. Заменяет только импортированные отметки одного сервиса в аккаунте. |
| `DELETE /v2/imports/{service}` | Убирает подключение и его импортированные отметки. Собственные лайки сохраняются. |
| `POST /v1/likes/changes` | Принимает до 200 изменений с `base_revision`. Применяет их целиком и возвращает новую `revision`. При устаревшей версии возвращает 409 и актуальную `revision`. |

Регистрация и вход выполняются без токена. Запросы к плейлисту и выход используют заголовок `Authorization: Bearer <token>`. Клиент запрашивает вход заново после истечения сессии. Сервер хранит записи по идентификатору сервиса и трека. Поддерживаются `spotify` и `yandex_music`. Протокол сохраняет `youtube` для совместимости со старыми клиентами и базами.

При открытии SQLite сервер и гостевой клиент поднимают версию схемы в одной транзакции. Старые лайки в v2 становятся собственными лайками Player, номера ревизий и порядок сохраняются. v1 читает собственные лайки у удалённых источников и при удалении снимает только собственную отметку. API v2 читает расширенный снимок и принимает изменения собственных лайков и сортировки библиотеки. Для отката старого бинарника используйте резервную копию его базы.

Пример тела запроса на изменение библиотеки, когда получена ревизия 12.

```json
{
  "base_revision": 12,
  "changes": [
    {
      "op": "like",
      "track": {
        "service": "spotify",
        "track_id": "track123",
        "title": "Song",
        "artist": "Artist"
      }
    },
    {
      "op": "unlike",
      "service": "yandex_music",
      "track_id": "456"
    }
  ]
}
```

При входе, возвращении приложения на передний план и после записи клиент запрашивает актуальный снимок. После ошибки сети клиент удерживает локальные действия до повторной отправки. При 409 он получает новый снимок и повторно применяет только ещё не учтённые локальные действия. Если одна запись изменилась и на сервере, и локально, клиент должен разрешить конфликт перед отправкой. Это правило также применяется после потери ответа на запрос.

Запись принимает заголовок `Idempotency-Key` из 32 строчных шестнадцатеричных символов. Повтор того же запроса с ключом, уже успешно применённым для аккаунта, возвращает исходную ревизию результата. Клиенту следует запросить текущий снимок отдельно. Повтор с другим телом возвращает 422. Конфликт ревизии без применения изменений возвращает 409 и не резервирует ключ. Сервер хранит хеш тела и ревизию в той же транзакции, что и изменения.

## Проверка

`cargo test --locked -p player-server` проверяет регистрацию, конфликт при двух запросах с одним логином, вход, две независимые сессии одного аккаунта, одновременную запись, обновление после конфликта, удаление лайка, сохранение базы при переоткрытии, изоляцию аккаунтов, защитные заголовки, ограничение частоты запросов и блокировку после серии ошибок входа, онлайн-резервирование `VACUUM INTO`, проверку целостности, восстановление с очисткой WAL-файлов, очистку истёкших сессий и отзыв сессий. Сценарий `scripts/test-server-ops.sh` проверяет эти команды на собранном бинарнике вместе с `SIGTERM` и аудитом JSONL-логов на отсутствие секретов. После развёртывания повторите проверку через HTTPS на ПК и телефоне с одним тестовым аккаунтом.
