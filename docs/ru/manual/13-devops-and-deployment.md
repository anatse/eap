# 13. DevOps: конфигурация и варианты развёртывания

Базовый сервер (`apps/server`) и web-клиент (`web/`) можно запускать без
Kubernetes. Кластер требуется для validation Jobs и managed-agent
controller/worker; dev-stack также имеет Kubernetes-профиль. В этом
репозитории нет готового production Helm chart. Серверные параметры
`AppConfig` задаются `APP_*`-переменными и считываются при запуске; изменение
требует перезапуска. У скриптов запуска, web-контейнера и agent controller
есть отдельные группы параметров, перечисленные ниже.

## 13.1. Полный список переменных окружения

Все переменные — `APP_<ИМЯ_ПОЛЯ_ВЕРХНИМ_РЕГИСТРОМ>`, например поле
`bind_addr` → `APP_BIND_ADDR`. Список ниже сверен напрямую с
`apps/server/src/config.rs` (единственный источник истины — не с
`README.md`/`DEMO.md`, где встречаются устаревшие имена, см. врезку в
конце раздела).

### Сеть и протоколы

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_BIND_ADDR` | `0.0.0.0:8080` | Адрес основного HTTP-листенера (REST, веб-интерфейс, MCP). |
| `APP_SSH_BIND_ADDR` | `0.0.0.0:2233` | Адрес git-over-SSH транспорта — отдельный порт, не мультиплексируется на HTTP. Не 2222: конфликтует с тестовым `sshfs`-стендом этого репозитория (`scripts/setup-shared-fs-mount.sh`), в проде это ограничение не действует. |
| `APP_SSH_HOST_KEY_PATH` | `./data/ssh_host_key` | Путь для персистентного SSH host key — без этого при каждом рестарте генерировался бы новый ключ и клиенты получали бы предупреждение о смене отпечатка. |
| `APP_TLS_ENABLED` | `false` | Нативный TLS на основном листенере (само-подписанный сертификат, генерируется один раз и переиспользуется). По умолчанию платформа предполагает TLS-терминацию перед собой (nginx-класс шлюз) — этот флаг для случаев, когда такого шлюза нет. |
| `APP_TLS_CERT_PATH` / `APP_TLS_KEY_PATH` | `./data/server_tls_cert.pem` / `./data/server_tls_key.pem` | Где переживает рестарты сертификат/ключ основного листенера. Читается только при `APP_TLS_ENABLED=true`. |
| `APP_GIT_CLONE_BASE_URL` | `http://127.0.0.1:8080` | Публичный адрес, по которому эфемерная k8s Job `validate_proposed_change` клонирует репозиторий. В реальном многонодовом развёртывании — обязательно внешне достижимый адрес, а не `127.0.0.1` (по умолчанию работает только когда под Job'ы шарит сетевой namespace хоста, как в `k8s/dev-stack/`). |
| `APP_MCP_ALLOWED_HOSTS` | `localhost,127.0.0.1,::1` | Allowlist заголовка `Host` для `/mcp` (защита от DNS rebinding, раздел 11.1). Пустая строка отключает проверку целиком. |

> Внутренний mTLS-листенер для callback'ов git-хуков (`internal_tls.rs`)
> **не настраивается вообще** — всегда `127.0.0.1:<эфемерный порт>`,
> генерируется заново при каждом старте процесса, наружу никогда не
> публикуется. Открывать его в firewall/Ingress не нужно и не следует.

### PostgreSQL и Redpanda (Kafka-протокол)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_DATABASE_URL` | `postgres://platform:platform@127.0.0.1:5432/platform` | Единственное хранилище метаданных (раздел 1). Сами git-объекты сюда никогда не попадают. |
| `APP_KAFKA_BROKERS` | `127.0.0.1:9092` | Адрес брокера шины доменных событий (по Kafka-протоколу — используется Redpanda, но подойдёт и настоящий Kafka). |

### Keycloak (identity-провайдер)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_KEYCLOAK_JWKS_URL` | `http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs` | Откуда сервер берёт публичные ключи для проверки входящих JWT. |
| `APP_KEYCLOAK_EXPECTED_AUDIENCE` | `platform-api` | Значение claim `aud`, которое должен нести токен — должно совпадать с `platform-api-audience` client scope в realm. |
| `APP_KEYCLOAK_JWKS_STATE_PATH` | `./data/keycloak-jwks.json` | Путь для персистентного last-known-good JWKS snapshot. Каталог должен сохраняться между рестартами. |
| `APP_KEYCLOAK_JWKS_STATE_INTEGRITY_KEY` | dev-значение `platform-dev-jwks-integrity-key` | Ключ проверки целостности локального snapshot. Заменить секретом окружения; хранить отдельно от файла snapshot. |
| `APP_KEYCLOAK_BASE_URL` | `http://127.0.0.1:8081` | Базовый URL Keycloak Admin API (для `KeycloakAdminClient` — разворачивание групп в участников, раздел 3.5). |
| `APP_KEYCLOAK_REALM` | `platform` | Realm. |
| `APP_KEYCLOAK_ADMIN_CLIENT_ID` / `APP_KEYCLOAK_ADMIN_CLIENT_SECRET` | `platform-server` / `platform-server-secret` | Собственная сервисная identity сервера для **исходящих** вызовов в Keycloak Admin API — никогда не используется для проверки входящих токенов. Значение по умолчанию — фиксированный dev-секрет из `keycloak/realm-export.json`, для реального развёртывания обязательно сменить. |

### Vault (KMS для `SecretStore`)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_VAULT_ADDR` | `http://127.0.0.1:8200` | Адрес Vault (конвертное шифрование секретов вебхуков, учётных данных зеркал и т. д. — раздел 12.7). |
| `APP_VAULT_TOKEN` | `platform-dev-root-token` | Токен доступа. Dev-значение по умолчанию — для реального развёртывания обязательно сменить. |
| `APP_VAULT_TRANSIT_KEY_NAME` | `platform-secrets-kek` | Имя ключа Transit-движка (`scripts/init-vault-transit.sh` создаёт его на dev-стенде). |

### Хранилище объектов (`BlobStore` — LFS, артефакты)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_BLOB_STORE_BACKEND` | `s3` | `"s3"` (S3-совместимое хранилище, по умолчанию — dev MinIO) или `"fs"` (обычный локальный каталог через `opendal`). Свободный текст, не enum — неизвестное значение отклоняется при старте громкой ошибкой. |
| `APP_BLOB_STORE_S3_BUCKET` | `blobtest` | Бакет. |
| `APP_BLOB_STORE_S3_ENDPOINT` | `http://127.0.0.1:9000` | Endpoint S3-совместимого хранилища. |
| `APP_BLOB_STORE_S3_REGION` | `us-east-1` | Регион (обязателен для S3 API, даже если хранилище не AWS). |
| `APP_BLOB_STORE_S3_ACCESS_KEY_ID` / `APP_BLOB_STORE_S3_SECRET_ACCESS_KEY` | `platform` / `platform123` | Учётные данные. Dev-значения — сменить для реального развёртывания. |
| `APP_BLOB_STORE_FS_ROOT` | `./data/blob-store` | Читается только при `APP_BLOB_STORE_BACKEND=fs`. |

Сами git-пакфайлы и loose-объекты (`RepositoryStorage`, `APP_REPO_ROOT`
ниже) в объектное хранилище никогда не попадают — только LFS-объекты и
артефакты релизов, см. `ARCHITECTURE.md` §4.9.

### Задачи (task tracker)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_TASK_TRACKER_URL` | `http://127.0.0.1:9300` | Базовый URL внешнего трекера задач для реального `TaskTrackerConnector` (`resolve_task_references`, раздел 11.3). По умолчанию указывает на референсный дубль (`scripts/task-tracker-reference-server.py`). |

### Хранилище репозиториев и индексов

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_REPO_ROOT` | `./data/repos` | Каталог с bare git-репозиториями. На реальном кластере это обычно **общая** файловая система (CephFS/NFS) — координация записи в один и тот же репозиторий идёт через Postgres-лизинг, не через локальность файлов. |
| `APP_GIT_REPLICA_ROOTS` | пустая строка | Дополнительные корни git-реплик через запятую. Пусто означает одиночное хранилище и требует quorum 1; при нескольких копиях укажите все корни и согласуйте кворум. |
| `APP_GIT_REPLICA_QUORUM` | `1` | Число копий, включая активную, подтверждающих запись. Если задан список roots, кворум должен быть от 2 до количества копий. Не путать с межрегиональным `APP_REGION_ROLE`. |
| `APP_SEARCH_INDEX_DIR` | `./data/search-index` | Каталог on-disk tantivy-индекса (полнотекстовый поиск по коммитам/коду). **Обязательно node-local, никогда не на общей ФС** — tantivy не поддерживает несколько писателей на один каталог; вторая нода, открывшая тот же путь на общей ФС, сразу упадёт с `FileAlreadyExists`. У каждой ноды кластера — собственная независимая копия индекса. |
| `APP_CODE_SEARCH_BATCH_BYTES` | `8388608` (8 МиБ) | Порог накопленного объёма контента перед flush'ем в tantivy при холодном backfill индекса кода — ограничивает пиковую память независимо от размера самого большого репозитория. |

### MCP и ИИ-агенты (раздел 11)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_MCP_RATE_LIMIT_BURST` | `300` | Token bucket: сколько вызовов «про запас» у одного субъекта до срабатывания устойчивого лимита (раздел 11.2). |
| `APP_MCP_RATE_LIMIT_REFILL_PER_SEC` | `1` | Скорость пополнения (вызовов/сек) после исчерпания резерва. |
| `APP_AGENT_RUN_BUDGET_LOW_ACTIONS` / `APP_AGENT_RUN_BUDGET_MEDIUM_ACTIONS` / `APP_AGENT_RUN_BUDGET_HIGH_ACTIONS` | `100` / `50` / `10` | Максимум действий, оцениваемых политикой, для запуска (`Agent Run`, раздел 11.3) низкого/среднего/высокого риска — высокий риск дополнительно всегда требует подтверждения человеком. |
| `APP_AGENT_RUN_ALLOWED_PATH_GLOBS` | `**/src/**,**/tests/**` | Через запятую — какие пути разрешены для изменений низкого/среднего риска. Значение по умолчанию рассчитано на этот же монорепозиторий — для реального развёртывания задать под свою структуру исходников. |
| `APP_VALIDATION_IMAGE_ALLOWLIST` | пустая строка в `AppConfig` | Allowlist для `validate_proposed_change`, точное совпадение имени. Пустое значение означает отсутствие ограничения. Корневой `run-platform.sh` подставляет dev-список, включая локальный `rust-validation` image, если переменная не задана; Compose задаёт собственный набор. Вне dev явно указывать ограниченный список. |
| `APP_KATA_RUNTIME_CLASS` | *(не задано)* | Имя `RuntimeClass` (`kata-qemu` в `k8s/kata-runtimeclass.yaml`) для реальной VM-изоляции `validate_proposed_change`. Не задано — Job идёт через обычный `runc` кластера. См. раздел 13.3. |

### Semantic search / embedding-модель (разделы 10.2, 11)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_INTELLIGENCE_ENABLED` | `true` | «Можно ли вообще» — при `false` `main()` не запускает автоматические semantic-consumer'ы и ONNX-модель никогда не грузится в фоне. Прямой вызов semantic-инструмента через MCP всё равно лениво подгрузит модель при первом обращении, даже если это `false` — флаг останавливает только автоматический фоновый путь. |
| `APP_INTELLIGENCE_BACKFILL_MODE` | `missing` | «Что делать при старте» — `off` (не восстанавливать историю), `missing` (безопасный дефолт — восстанавливать только отсутствующие/устаревшие проекции), `full` (полная переиндексация, явный выбор оператора). Неизвестное значение отклоняется при старте, не подставляется молча. |
| `APP_EMBEDDING_MODEL_DIR` | `./data/embedding-model` | Каталог с локальным бандлом модели (`onnx/model.onnx` + 4 файла токенайзера). Сервер **никогда** не обращается в сеть за моделью — бандл нужно заранее положить туда образом или volume'ом; подробности и точный список файлов — `docs/offline-embedding-model-bundle.md`. При `APP_INTELLIGENCE_ENABLED=true` бандл загружается и проверяется **сразу при старте процесса** — неполный/битый бандл — это громкий отказ старта, а не тихая деградация, обнаруживаемая только на первом реальном обращении к семантике. |
| `APP_EMBEDDING_INTRA_THREADS` | min(CPU, 4) | Потолок потоков ONNX Runtime внутри одной операции эмбеддинга — без него `fastembed` использует все CPU хоста, что для фонового индексатора на многоядерной машине избыточно. |
| `APP_EMBEDDING_BATCH_SIZE` | `1` | Сколько текстов в одном инференс-батче ONNX. **Безопасный диапазон 1..=32**, 1 — всегда безопасное значение по умолчанию; поднимать только после измерения на реальном корпусе (живой регресс при неудачном batch=32 без бюджетирования по токен-позициям — раздел «Ресурсный бюджет startup-backfill» истории проекта). |

### Индексация и производительность

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_TOKIO_WORKER_THREADS` | min(CPU, 16) | Потолок async worker pool — дефолт Tokio (один воркер на CPU хоста) избыточен для этого I/O-тяжёлого сервера на многоядерных машинах разработчиков. |
| `APP_INDEX_BACKFILL_CONCURRENCY` | `1` | Сколько холодных backfill'ов индекса могут идти одновременно (шесть обходов делят общий семафор — раздел 12.2, «Стартовый backfill»). Обходы делят tantivy writer'ы и ONNX embedder, так что поднимать это — измеримый компромисс с памятью, не бесплатная прибавка throughput. |

### Outbox relay (доставка доменных событий)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_OUTBOX_MIN_IDLE_INTERVAL_MS` | `250` | Минимальный fallback-сон релея outbox в простое между пробуждениями по `LISTEN/NOTIFY`. |
| `APP_OUTBOX_MAX_IDLE_INTERVAL_MS` | `5000` | Верхняя граница fallback-интервала. |
| `APP_OUTBOX_MAX_DELIVERY_DELAY_MS` | `2000` | Обещанный верхний предел задержки доставки для только что закоммиченной строки outbox. |

Все три валидируются друг относительно друга при старте (`min ≤ max`,
`delivery ≥ min`, обе границы ≤ 1 часа) — несогласованные значения
останавливают запуск процесса, а не просто ведут себя странно в проде.

### Зеркалирование (push/pull-репозитории)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_MIRROR_FAILURE_BACKOFF_BASE_SECS` | `900` (15 мин) | Начальная задержка перед повтором упавшей синхронизации зеркала. |
| `APP_MIRROR_FAILURE_BACKOFF_MAX_SECS` | `21600` (6 ч) | Потолок задержки — удваивается на каждый последовательный отказ, но не выше этого значения. |
| `APP_MIRROR_SCHEDULER_INTERVAL_SECS` | `300` (5 мин) | Период между проходами планировщика зеркал. |

### Гео-репликация (раздел 12.5)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_REGION_ROLE` | `primary` | `"primary"` или `"read_replica"`. Свободный текст — неизвестное значение останавливает старт громкой ошибкой, не тихо считается `primary`. |
| `APP_PRIMARY_BASE_URL` | *(не задано)* | Обязательно при `APP_REGION_ROLE=read_replica` — реальный внешне достижимый адрес региона записи, куда форвардятся все write-запросы. Задать без `read_replica` — тоже громкая ошибка старта. |

### 13.1.1. Иерархия отказов и порядок включения доступности

Доступность нужно оценивать по уровням: **узел → зона доступности → регион →
межрегиональный контур**. Отказ пода, диска или узла должен переживаться
внутри региона выбором здоровой копии. Потеря зоны требует размещения
независимых копий в разных зонах. Потеря региона — это уже операторское
переключение на заранее подготовленную `read_replica`. Между регионами
репликация асинхронная; active-active с несколькими писателями не является
поддерживаемой целью этого контура.

Целевые показатели G1 считаются за окно 30 дней и по успешным операциям, а не
по одному health-check процесса:

| Класс операций | Цель |
|---|---:|
| Чтение репозитория и API/MR | 99,99% |
| Запись в репозиторий | 99,95% |
| Деградируемые функции (поиск и семантика) | 99,5% |

Порядок работ обязателен:

1. Сначала включить показатели по классам операций и проверить, что отказ
   записи не скрывается успешным чтением, а живой процесс не считается
   доступным автоматически.
2. Затем подтвердить кворум метаданных и независимые копии Git-объектов внутри
   региона. Общая ФС допустима для небольшого развёртывания, но сама по себе
   не доказывает переживание потери одного failure domain.
3. После этого выполнить реальные учения:

   ```bash
   ./scripts/check-postgres-quorum.sh
   ./scripts/run-intra-region-drills.sh
   ```

   Скрипт возвращает `result.json` с итогом и длительностью каждого
   учения. Регулярный запуск описан в
   `.github/workflows/intra-region-drills.yml`; отсутствие
   Kubernetes/HA не считается успешным пропуском.
4. Только после зелёного внутри-регионального evidence переходить к
   межрегиональной репликации и процедуре promotion. Переключение региона
   должно иметь отдельные измеренные RPO/RTO и не использоваться как замена
   автоматическому восстановлению после отказа узла.

### Безопасность и авторизация

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_STRICT_ORG_SCOPING` | `true` | При `true` репозиторий без организации отклоняется на уровне API (`400`) вместо того, чтобы быть доступным на чтение/запись любому аутентифицированному пользователю (раздел 3.3). `true` по умолчанию исторически безопасно только потому, что на момент включения этого дефолта на живой БД дого-стенда было измеримо ноль org-less репозиториев — развёртывание, ещё не прогнавшее эквивалентную миграцию, должно явно выставить `false`, пока не прогонит. |

### Наблюдаемость (OTLP — раздел 12.4)

| Переменная | По умолчанию | Смысл |
|---|---|---|
| `APP_OTLP_ENDPOINT` | *(не задано)* | Адрес OTLP/gRPC-приёмника (OpenObserve). **Не задано по умолчанию** — трассировка/логи остаются только в stdout-JSON, ничего никуда не экспортируется; это opt-in инструментирование, не обязательная зависимость. |
| `APP_OTLP_AUTH_EMAIL` / `APP_OTLP_AUTH_PASSWORD` | `admin@platform.dev` / `Platform-Dev-Obs1!` | Basic-auth для OTLP-эндпоинта — читаются только когда `APP_OTLP_ENDPOINT` задан. Dev-значения по умолчанию. |
| `APP_OTLP_ORGANIZATION` | `default` | Мульти-тенантная единица OpenObserve (её собственная всегда существующая org, не изобретение платформы). |
| `APP_OTLP_STREAM_NAME` | `platform_server` | Имя потока и для трасс, и для логов (различаются по типу потока, не по имени). |

### Аллокатор памяти

Не `APP_`-переменная — релизный бинарник использует jemalloc, управляемый
собственной стандартной переменной `MALLOC_CONF` (например,
`background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:1000,narenas:16`).
Задаётся через манифест развёртывания, а не смену исходного кода — так
удержание памяти аллокатором остаётся операторской политикой уровня
окружения, а не скрытым лимитом в коде.

> **Расхождения между `README.md`/`DEMO.md` и реальным кодом.** Оба файла
> в отдельных местах называют переменную `APP_INTELLIGENCE_BACKFILL_ENABLED`
> — такого поля в `AppConfig` нет и никогда не было; реальное имя —
> `APP_INTELLIGENCE_BACKFILL_MODE` (значения `off`/`missing`/`full`, не
> булево). Тот же класс расхождения между текстом документа и кодом, что
> уже отмечен в разделах 3.3 и 4.4 этого руководства — ориентируйтесь на
> `apps/server/src/config.rs`, таблицы выше сверены с ним напрямую.

### Переменные web-клиента

Для исходного Vite dev-сервера доступны переменные:

| Переменная | Fallback | Назначение |
|---|---|---|
| `VITE_API_BASE_URL` | `http://127.0.0.1:8080` по HTTP; `/api` по HTTPS | Base URL REST/MCP gateway. При HTTPS `/api` проксируется Vite на backend, чтобы браузеру не требовалось отдельно доверять self-signed сертификату backend. |
| `VITE_KEYCLOAK_ISSUER` | `http://127.0.0.1:8081/realms/platform` | Issuer realm; host должен совпадать с настройкой Keycloak и claim `iss` у JWT. |
| `VITE_KEYCLOAK_CLIENT_ID` | `platform-web` | OIDC client id. |
| `VITE_SSH_CLONE_HOST` | `127.0.0.1:2233` | Host:port, показываемый для SSH clone URL. |
| `VITE_DEV_HTTPS` | `false` | Включает HTTPS на Vite dev-сервере с локальным self-signed сертификатом. Для согласованного локального запуска backend задайте `APP_TLS_ENABLED=true`. |
| `VITE_API_PROXY_TARGET` | HTTP/HTTPS backend на `127.0.0.1:8080` в зависимости от протокола страницы | Переопределяет цель same-origin `/api` proxy. |

Origin страницы должен совпадать с redirect URI/web origin клиента Keycloak;
если host отличается (`localhost` вместо `127.0.0.1`, или наоборот), настройте
Keycloak client и frontend согласованно.

Опубликованный web-контейнер использует runtime-переменные
`API_BASE_URL`, `KEYCLOAK_ISSUER`, `KEYCLOAK_CLIENT_ID` и `SSH_CLONE_HOST`:
entrypoint генерирует `/config.json` при запуске контейнера. Это отличается
от `VITE_*`, которые Vite подставляет при сборке.

### Managed-agent controller и worker

Параметры ниже относятся к `scripts/run-agent-controller-k8s.sh` и
`k8s/dev-stack/agent-controller.yaml`, а не к серверному `AppConfig`.
Скрипт собирает образы, импортирует их в containerd ноды кластера, обновляет
ConfigMap/Secrets и перезапускает Deployment; новые значения применяются
после rollout.

| Переменная | Обязательность / значение скрипта | Назначение |
|---|---|---|
| `APP_AGENT_CONTROLLER_TOKEN` | обязательна | Scoped PAT controller. Хранится в Kubernetes Secret; не помещать в командную историю или репозиторий. |
| `APP_WORKER_REPOSITORY_URL` | обязательна | Git URL репозитория для worker checkout. |
| `APP_WORKER_BASE_REF` | `master` | Базовая ветка checkout. |
| `APP_WORKER_MODEL_URL` | обязательна | OpenAI-compatible endpoint, достижимый из pod. |
| `APP_WORKER_MODEL_ID` | `qwen2.5-coder:1.5b-instruct` | Идентификатор модели для API-вызовов. |
| `APP_WORKER_MODEL_TOOL_CALL_MODE` | `standard` | Режим декодирования tool calls. Для Ollama JSON-content укажите `ollama-json-content`, если модель/сервер требуют его. |
| `APP_WORKER_MODEL_API_KEY` | обязательна | API credential. Скрипт записывает его в Kubernetes Secret `agent-worker-model-credentials`; для локального Ollama допустима непустая фиктивная строка, если endpoint игнорирует ключ. |
| `APP_WORKER_CHECK_COMMAND` | обязательна | Команда проверки checkout. |
| `APP_WORKER_TASK_PROMPT` | пусто | Дополнительная инструкция worker; не секрет. |
| `APP_WORKER_ALLOWED_COMMANDS` | `cargo,git` | Разрешённые команды worker. Ограничить до нужд проекта. |
| `APP_WORKER_COMMAND_TIMEOUT_SECONDS` | `300` | Лимит времени команды проверки. |
| `APP_WORKER_TLS_INSECURE` | `true` | Разрешить недоверенный TLS для локальной разработки; для доверенного/prod контура использовать `false` и корректные сертификаты. |
| `APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL` | `https://<InternalIP>:8080` | URL платформы, достижимый из worker pod; скрипт выводит его из первой Kubernetes-ноды, при необходимости переопределить. |
| `APP_AGENT_CONTROLLER_KAFKA_BROKERS` | `redpanda-internal.<namespace>.svc.cluster.local:19092` | Broker controller, если service/namespace отличается. |
| `APP_AGENT_CONTROLLER_ENABLED` | manifest: `true` | Включить reconciliation controller. |
| `APP_AGENT_CONTROLLER_MODE` | manifest: `managed` | Режим controller. |
| `APP_AGENT_CONTROLLER_RECONCILE_INTERVAL_SECS` | manifest: `5` | Интервал reconciliation. |
| `APP_AGENT_CONTROLLER_NAMESPACE` | namespace pod | Namespace для создаваемых Jobs; manifest берёт значение через Downward API. |
| `APP_AGENT_CONTROLLER_INTENT_DIR` | `/var/lib/agent-controller/intents` | Каталог локального intent state controller, смонтирован отдельным volume. Для production определить требования к восстановлению. |
| `APP_AGENT_CONTROLLER_PROFILE_CATALOG` | ConfigMap `agent-controller-profile-catalog` | JSON bootstrap-каталог profiles, deployments и runtimes, сформированный helper-скриптом. |
| `APP_PLATFORM_BASE_URL` | равен worker platform URL | URL платформы для controller API. |
| `APP_PLATFORM_INSECURE_TLS` | manifest: `true` | Разрешить self-signed TLS; отключить вне локального dev-контура. |
| `APP_WORKER_MODEL_SECRET_NAME` / `APP_WORKER_MODEL_SECRET_KEY` | `agent-worker-model-credentials` / `api_key` | Secret и ключ, из которого worker читает credential; helper настраивает их сам. |
| `AGENT_CONTROLLER_NAMESPACE` | `platform-dev` | Namespace ресурсов скрипта. |
| `AGENT_CONTROLLER_IMAGE` / `AGENT_WORKER_IMAGE` | локальные `:dev` образы | Теги образов для сборки и импорта в Kubernetes. |
| `AGENT_WORKER_CAPABILITIES` | `mvp,managed-agent-execution` | Capability labels профиля, список через запятую. |

Текущая версия скрипта формирует dev-профили `qwen-coder` и `qwen-explorer`.
Это bootstrap-конфигурация текущего стенда, а не утверждение, что все
catalog-driven настройки уже переведены с env/ConfigMap на UI. Экран моделей
находится по `/orgs/:orgId/models`; границы незавершённого сквозного пути
см. OpenSpec change `model-provider-admin`.

### Персистентность и восстановление dev-стенда

Для независимого от checkout локального запуска задайте `APP_RUNTIME_DIR`
в каталог на постоянном диске. `run-platform.sh` передаёт туда mutable data:
репозитории, локальные индексы, JWKS snapshot, сертификаты, blob-store и
embedding bundle (если он установлен). Не указывайте `/tmp` или каталог,
который удаляется при перезагрузке. Модель embedding — отдельный offline
bundle; при включённом `APP_INTELLIGENCE_ENABLED=true` отсутствие ONNX-файла
может остановить старт сервера.

Для dev Kubernetes сначала проверяйте, что PV/PVC используют host path под
`/var/lib/platform-dev-stack`, а не стандартный hostPath под `/tmp`. Сохраняйте
также базу, MinIO, очереди и Ollama model volume; конкретный манифест и порядок
восстановления — [`k8s/dev-stack/README.md`](../../../k8s/dev-stack/README.md).
Для текущей машины типовой повторный старт после reboot — проверить
контекст и состояние уже установленного кластера, не создавать новый профиль:

```sh
kubectl config current-context
kubectl get nodes -o wide
kubectl get pv
kubectl get pvc -n platform-dev
kubectl get pods -n platform-dev
```

Когда инфраструктурные pod'ы Ready, запустите платформу из любого checkout,
но с тем же постоянным путём данных, который использовался до перезагрузки:

```sh
APP_RUNTIME_DIR=/home/tolik/enterprise-git-platform-runtime sh ./run-platform.sh up
```

Затем запустите dev web-клиент из каталога `web/` (для HTTPS backend):

```sh
VITE_DEV_HTTPS=true npm run dev -- --host 127.0.0.1
```

Путь runtime в примере — значение именно этого стенда, замените его на свой.
Перед запуском сервера проверьте в `kubectl get pvc` и `kubectl get pods`, что
PostgreSQL, Keycloak, Redpanda, MinIO, Vault и Ollama используют сохранённые
тома и готовы; startup-скрипт применит миграции и инициализирует нужные
сервисы, затем соберёт и запустит сервер. Offline ONNX embedding bundle
хранится отдельно от Ollama-моделей: при включённом
`APP_INTELLIGENCE_ENABLED=true` его отсутствие всё ещё может прервать старт.
Не запускайте `minikube delete` как обычный recovery шаг: выбранный kube
context и persistent volumes надо диагностировать отдельно.

## 13.2. Варианты развёртывания

Четыре независимых, документированных пути — не альтернативные версии одного
и того же, а разные сценарии использования.

### 13.2.1. Contributor dev-стенд (`docker-compose.yml`)

Сам сервер запускается из исходников (`cargo run --bin server`), а
`docker-compose.yml` (или `podman compose`) поднимает только
инфраструктуру: Postgres, Redpanda, Keycloak, MinIO, Vault, OpenObserve —
семь сервисов, все опубликованы на `127.0.0.1`. После `docker compose up
-d` обязательны ещё три шага, не опциональны: `./scripts/migrate.sh`
(применяет `db/changelogs/` через Liquibase), `./scripts/init-minio-bucket.sh`,
`./scripts/init-vault-transit.sh` — контрактные тесты, которые они
обслуживают, честно падают, если ресурс не подготовлен, а не тихо
пропускаются. Сервер можно запускать вручную (`cargo run --bin server`)
после настройки окружения либо через `sh ./run-platform.sh up`: wrapper
запускает demo orchestration, миграции, init шаги и релизную сборку сервера.
Не запускайте оба варианта одновременно на одном порту. Полная инструкция —
`README.md`, раздел «Running the dev stack».

### 13.2.2. Docker demo-бандл (`docker-compose.demo.yml`)

Самодостаточная версия «просто попробовать» — два реальных образа
приложения (`server`, `web`, собираются локально или тянутся с Docker
Hub), плюс минимальная инфраструктура (Postgres, Redpanda, Keycloak,
Vault — без MinIO/OpenObserve, они не нужны для базовой работы).
Предзаполнен демо-организацией и двумя репозиториями. Требует Docker
Compose v2 (не `podman-compose`/legacy `docker-compose` v1 — использует
`depends_on: condition: service_completed_successfully`, которого у них
нет) и Linux (или Linux VM — `keycloak`/`server`/`web` работают в режиме
`network_mode: host`, недоступном на Docker Desktop для Mac/Windows
напрямую). По умолчанию `APP_INTELLIGENCE_ENABLED=false` — стартует без
модели вообще; включение semantic search требует смонтировать офлайн-бандл
(`APP_EMBEDDING_MODEL_HOST_DIR`) и явно выставить
`APP_INTELLIGENCE_ENABLED=true`. Полная инструкция, включая таблицу
конфигурации веб-образа (`API_BASE_URL`/`KEYCLOAK_ISSUER`/
`KEYCLOAK_CLIENT_ID`/`SSH_CLONE_HOST`, читаются при **старте контейнера**,
не запечены в сборку) и объяснение `network_mode: host` — `DEMO.md`.

**Чего в demo-бандле нет.** `validate_proposed_change` (раздел 11.6) без
реального Kubernetes-кластера сообщает ошибку конфигурации при вызове —
бандл его не поднимает; всё остальное работает как обычно.
Multi-node/гео-репликация тоже не поднимаются — бандл всегда один
инстанс `server`.

### 13.2.3. Публикация образов

Оба образа публикуются в **один** Docker Hub репозиторий
(`anatolse/entegit`), различаются тегом — `:server` и `:web`, плюс
датированные снапшоты (`:server-YYYY.MM.DD`) на каждую публикацию:

```sh
docker login
docker compose -f docker-compose.demo.yml build
docker compose -f docker-compose.demo.yml push
```

`:server`'s runtime-образ собран `FROM scratch` — ни пакетного менеджера,
ни дистрибутива целиком, только собранный бинарник, `git` (сервер шеллится
в него на каждую git-протокольную операцию), реальные хуки, которые `git`
запускает при создании репозитория, и точный список динамических библиотек,
собранный через `ldd`, а не угаданный вручную. Миграции (`db/changelogs/`)
запечены в образ на `/db-changelogs` — доступны без клонирования этого
репозитория:

```sh
docker create --name entegit-extract anatolse/entegit:server
docker cp entegit-extract:/db-changelogs ./db-changelogs
docker rm entegit-extract
```

### 13.2.4. Kubernetes: что реально есть, а что нет

**Готового Helm-чарта или manifest'ов для развёртывания самой платформы в
production Kubernetes в этом репозитории нет.** То, что есть в `k8s/` —
два отдельных, не пересекающихся назначения:

1. **`k8s/dev-stack/`** — манифесты инфраструктурных сервисов dev-стенда
   (не самого `server`) для Kubernetes-кластера. Применяйте их только после
   проверки `kubectl config current-context`; драйвер, ноды и container
   runtime зависят от выбранного оператором кластера. `hostNetwork: true`
   на pod'ах —
   осознанное dev-only удобство (под живёт в том же сетевом namespace, что
   и хост, поэтому все существующие скрипты/переменные окружения работают
   без изменений), никогда не то, что сделало бы настоящее
   мульти-тенантное развёртывание. Порядок применения манифестов и
   реальные грабли (default `StorageClass` на `/tmp`, который стирается
   при перезагрузке) — `k8s/dev-stack/README.md`.
2. **Кластер для execution Jobs** — validation `validate_proposed_change`
   (раздел 11.6/13.3), managed-agent controller/worker и другие
   deployment-specific Jobs. Для validation сервер
   подключается стандартным `kube::Client::try_default()` (in-cluster
   service account, если сам сервер запущен в поде, иначе
   `KUBECONFIG`/`~/.kube/config`) и создаёт короткоживущий `Job` в
   namespace `ci-jobs` при каждом вызове инструмента. Managed-agent
   controller — отдельный долгоживущий workload, который reconciles задачи
   и создаёт worker Jobs по выбранным профилям.

Развёртывание самой платформы (`server`/`web`) в production Kubernetes —
задача оператора: взять опубликованные образы (13.2.3), написать
собственные `Deployment`/`Service`/`Ingress`/`Secret`-манифесты под свой
кластер, передать настройки из раздела 13.1 через переменные окружения
контейнера. Готового первоклассного пути (`helm install ...`) платформа
сегодня не предоставляет — это открытый, неначатый пробел, а не что-то,
что просто плохо задокументировано.

## 13.3. Kata Containers и песочница валидации

Kubernetes используется для validation Jobs, managed-agent
controller/worker и dev-stack (см. 13.2.4). Kata Containers относится только
к изоляции validation Job'ов `validate_proposed_change` (раздел 11.6); это
не runtime для managed-agent worker Jobs.

**Что реально создаёт вызов инструмента** — не шаблон
`k8s/ci-job-template.yaml` (это отдельный, отмеченный как design-only
артефакт для ещё не реализованного Phase 6 CI Controller — сам код его
не применяет), а `Job`, собранная кодом на лету
(`crates/agentgw::AgentGateway::run_validation_job`): контейнер клонирует
запрошенный `ref` по свежему, минутному PAT, выполняет заданную команду,
`restartPolicy: Never`, `backoffLimit: 0`, `automountServiceAccountToken:
false`, `runAsNonRoot: true` с фиксированным `runAsUser: 1000` (не только
`runAsNonRoot`, иначе образ без собственного non-root `USER` — то есть
почти любой произвольный образ тулчейна — вообще не стартует), все
Linux-capabilities сброшены.

**Профили песочницы** (`sandbox_profile`, вычисляется сервером из
`agent_run_policy_decision` — не параметр, который выставляет вызывающий
напрямую):

| Профиль | RuntimeClass | Поведение без настроенного `APP_KATA_RUNTIME_CLASS` |
|---|---|---|
| `isolated` | Kata, если задан `APP_KATA_RUNTIME_CLASS` | Падает обратно на обычный `runc` кластера — не ошибка. |
| `isolated-human-gated` | Kata, обязательно | Явная ошибка при вызове — эта планка риска требует настоящей VM-изоляции, `runc` не подходит. |

**Namespace создаётся не инструментом.** С 2026 инструмент больше не
создаёт `ci-jobs` сам при отсутствии — реальный, найденный вживую пробел
безопасности: оператор мог применить `NetworkPolicy` к этому namespace,
а следующий вызов инструмента, если бы namespace был удалён, тихо
пересоздал бы его уже без политики. Единственный способ, которым `ci-jobs`
теперь возникает — `kubectl apply -f k8s/ci-jobs-networkpolicy.yaml`
(namespace + default-deny-egress `NetworkPolicy` в одном манифесте,
применяются только вместе). Вызов инструмента без применённого манифеста
— явная, понятная ошибка, а не автосоздание.

**Честное ограничение `NetworkPolicy`, проверенное вживую, не
предполагаемое**: dev-кластер этого проекта (`k8s/dev-stack/`) использует
flannel как единственный CNI, а flannel **не реализует enforcement
`NetworkPolicy` вообще** — объект принимается API-сервером и хранится в
etcd, но ничего в кластере фактически не ограничивает egress. Проверено
вручную: pod-зонд в `ci-jobs` с применённой политикой одинаково свободно
открыл TCP-соединение и на разрешённый политикой порт 8080, и на
неразрешённый 5432. **Для реального ограничения egress нужен
enforcing-CNI (Calico, Cilium, kube-router и т. п.)** — платформа сама
этого не проверяет и не может гарантировать через один только
`kubectl apply`.

`k8s/kata-runtimeclass.yaml` — сам объект `RuntimeClass`, только
рекламирует, что нода с уже установленным containerd-шимом Kata может
принимать поды с `runtimeClassName: kata-qemu`; ничего не устанавливает.
По текущему стендовому испытанию QEMU запускается, но контейнер Job не
переходит к checkout; Kubernetes-доказательство изоляции поэтому не
завершено. Не считайте наличие RuntimeClass или запуск QEMU достаточным
подтверждением работоспособности sandbox. Диагностика и операторские шаги —
в `k8s/README.md`.

## 13.4. Sizing: сколько ресурсов реально нужно

Полные измерения (RAM/CPU/диск, реальные числа с живого релизного
бинарника, не оценки) — `docs/sizing.md`. Коротко:

- **RAM в простое** (`intelligence`-слой ни разу не сработал): ~60 МБ
  `VmRSS`. Не зависит от числа репозиториев — не измерено ни одного
  компонента, растущего пропорционально их количеству.
- **RAM с загруженной ONNX-моделью**: скачок ещё примерно на ~210 МБ —
  разовая стоимость самой загрузки модели, отдельно от рабочего набора
  реального backfill'а (зависит от объёма данных, измерять на своём
  корпусе).
- **CPU в простое**: ~9% одного ядра, независимо от числа репозиториев —
  это фоновый опрос (heartbeat консьюмеров Kafka, лизинг кластера, поллинг
  outbox), масштабируется временем, не количеством репозиториев.
- **Диск**: единственный ресурс, реально растущий с числом
  репозиториев/коммитов — commit search индекс (tantivy) при измеренной
  ставке ~211 байт/коммит. Размер самих git-объектов — не измерен и не
  формализован намеренно: зависит от содержимого репозиториев оператора,
  а не от платформы.

Пять реальных операторских рычагов для холодного старта на большом парке
репозиториев — `APP_TOKIO_WORKER_THREADS`, `APP_INDEX_BACKFILL_CONCURRENCY`,
`APP_INTELLIGENCE_BACKFILL_MODE=off`, `APP_EMBEDDING_INTRA_THREADS`,
`APP_EMBEDDING_BATCH_SIZE` — все уже описаны в таблицах раздела 13.1.

## 13.5. Смежные темы, вынесенные в отдельные разделы/документы

- **Гео-репликация** (`APP_REGION_ROLE`, RPO/RTO, реальный дриль
  промоушена) — раздел 12.5 этого руководства и полный runbook
  `docs/geo-replication.md`.
- **Резервное копирование** — раздел 12.6.
- **Секреты** (Vault, конвертное шифрование) — раздел 12.7.
- **Офлайн-бандл embedding-модели** — точный список файлов и проверка
  перед запуском вынесены в отдельный документ,
  `docs/offline-embedding-model-bundle.md`, а не дублируются здесь.
