# Сервер аккаунтов и синхронизации

`player-server` хранит аккаунты приложения и «Лайкнутые» в SQLite. У каждого устройства своя сессия сроком до 30 дней. Пароли хешируются с Argon2id и случайной солью, в базе хранится хеш токена сессии. Пользователь может создать аккаунт из окна Player или через API. [OWASP Password Storage](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html)

## Локальный запуск

Запустите сервер и нажмите «Создать аккаунт» в окне Player. Логин регистронезависимый, длиной от 3 до 64 символов. Допустимы латинские буквы, цифры, точка, дефис и подчёркивание. Пароль должен содержать от 15 до 256 символов.

```sh
cargo run --locked -p player-server -- serve
```

Процесс слушает только loopback. По умолчанию адрес `127.0.0.1:8080`, файл базы `player-server.sqlite3` в рабочей директории. Параметры можно переопределить через `PLAYER_SERVER_ADDR` и `PLAYER_SERVER_DB`. Для создания аккаунта из консоли администратор может выполнить `cargo run --locked -p player-server -- create-user listener`. Команда запросит пароль дважды без отображения и должна использовать ту же базу.

## Развёртывание на выделенном Linux-сервере

Соберите только сервер. Для Debian и Ubuntu нужны стабильный Rust и C-компилятор из `build-essential`. SQLite входит в сборку. Для внешнего доступа используйте домен с сертификатом HTTPS и обратный прокси.

```sh
cargo build --release --locked -p player-server
sudo install -m 0755 target/release/player-server /usr/local/bin/player-server
sudo useradd --system --no-create-home --shell /usr/sbin/nologin player-sync
```

Конфигурация `/etc/systemd/system/player-server.service` создаёт каталог для базы, запускает процесс от отдельного пользователя и останавливает его через SIGINT. [Документация systemd](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)

```ini
[Unit]
Description=Player account sync
After=network.target

[Service]
User=player-sync
StateDirectory=player-sync
StateDirectoryMode=0700
WorkingDirectory=/var/lib/player-sync
Environment=PLAYER_SERVER_DB=/var/lib/player-sync/player-server.sqlite3
UMask=0077
ExecStart=/usr/local/bin/player-server serve
KillSignal=SIGINT
Restart=on-failure
NoNewPrivileges=true

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now player-server
sudo -u player-sync env PLAYER_SERVER_DB=/var/lib/player-sync/player-server.sqlite3 \
  /usr/local/bin/player-server create-user listener
curl -fsS -o /dev/null http://127.0.0.1:8080/health
```

Пример конфигурации Nginx для размещения внутри `http {}`. Подставьте имя сервера и пути к выпущенным сертификатам. Запросы входа и регистрации используют общий лимит на каждый IP-адрес. [Документация Nginx](https://nginx.org/en/docs/http/ngx_http_limit_req_module.html)

```nginx
limit_req_zone $binary_remote_addr zone=player_auth:10m rate=10r/m;

server {
    listen 443 ssl;
    server_name music.example.com;
    ssl_certificate /etc/letsencrypt/live/music.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/music.example.com/privkey.pem;
    client_max_body_size 2m;

    location ~ ^/v1/(session|accounts)$ {
        limit_req zone=player_auth burst=5 nodelay;
        limit_req_status 429;
        proxy_pass http://127.0.0.1:8080;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```

Проверьте конфигурацию командой `sudo nginx -t`, примените через `sudo systemctl reload nginx` и проверьте `https://music.example.com/health`. Клиенты используют HTTPS-адрес. Для резервного копирования работающей базы используйте механизм резервного копирования SQLite. Перед обновлением сервера убедитесь, что резервная копия восстанавливается.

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

Регистрация и вход выполняются без токена. Запросы к плейлисту и выход используют заголовок `Authorization: Bearer <token>`. Клиент запрашивает вход заново после истечения сессии. Сервер хранит записи по идентификатору сервиса и трека. Доступные сервисы — `spotify`, `yandex_music` и `youtube`.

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
      "service": "youtube",
      "track_id": "video456"
    }
  ]
}
```

При входе, возвращении приложения на передний план и после записи клиент запрашивает актуальный снимок. После ошибки сети клиент удерживает локальные действия до повторной отправки. При 409 он получает новый снимок и повторно применяет только ещё не учтённые локальные действия. Если одна запись изменилась и на сервере, и локально, клиент должен разрешить конфликт перед отправкой. Это правило также применяется после потери ответа на запрос.

Запись принимает заголовок `Idempotency-Key` из 32 строчных шестнадцатеричных символов. Повтор того же запроса с ключом, уже успешно применённым для аккаунта, возвращает исходную ревизию результата. Клиенту следует запросить текущий снимок отдельно. Повтор с другим телом возвращает 422. Конфликт ревизии без применения изменений возвращает 409 и не резервирует ключ. Сервер хранит хеш тела и ревизию в той же транзакции, что и изменения.

## Проверка

`cargo test --locked -p player-server` проверяет регистрацию, конфликт при двух запросах с одним логином, вход, две независимые сессии одного аккаунта, одновременную запись, обновление после конфликта, удаление лайка, сохранение базы при переоткрытии и изоляцию аккаунтов. После развёртывания повторите проверку через HTTPS на ПК и телефоне с одним тестовым аккаунтом.
