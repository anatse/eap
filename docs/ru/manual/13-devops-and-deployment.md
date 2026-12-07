# 13. DevOps: конфигурация и варианты развёртывания

## С чего начать настройку агента

Для пользовательской настройки по шагам со снимками UI откройте
[руководство по настройке агентов и моделей](15-agent-setup.md). Этот раздел
ниже оставлен как краткая карта и справочник по полям каталога и эксплуатации.

В этой главе описаны два разных способа работы с агентом. Сначала выберите
нужный сценарий — настройки у них не взаимозаменяемы:

| Что нужно | Где настраивать | Перейти к |
|---|---|---|
| Контроллер платформы сам создаёт Kubernetes Job для задачи | Каталог организации: Provider → Deployment → Agent profile → Runtime → Assignment; затем очередь задач репозитория | [Пошаговая настройка managed worker](#1312-поставщики-модели-профили-агента-runtime-и-skills) |
| Внешняя модель (Ollama, OpenAI API или совместимый gateway) используется внутри Job | Provider и Deployment в том же каталоге; URL должен быть достижим именно из worker Pod | [Примеры Provider и Deployment](#локальная-модель-или-облачный-api--managed-worker) |
| Человек запускает Claude Code/Codex и подключает инструменты платформы | MCP endpoint `/mcp` и отдельный ограниченный PAT; profile/runtime каталога не используются | [Внешние MCP-клиенты](#внешний-агент-claude-code-и-codex-через-mcp) |
| ChatGPT подключается как MCP app | Нужны доступный по HTTPS endpoint и OAuth для пользовательской авторизации; текущий MCP принимает PAT, OAuth discovery/flow платформой не реализованы | [Ограничения ChatGPT](#chatgpt-текущая-граница-интеграции) |

### Схема managed worker

```text
Provider (URL + ссылка на secret)
  → Deployment (model ID + совместимый протокол + skills)
  → Agent profile (образ worker + ресурсы + изоляция)
  → Runtime (роль explore/coding/propose связывает profile и deployment)
  → Assignment (где profile разрешён)
  → задача/intent → controller → Kubernetes Job → Agent Run
```

Быстрый практический порядок: создайте Provider и сохраните credential;
добавьте Deployment выключенным, выполните **Verify** и включите только после
успеха; создайте готовый Agent profile с digest worker image; свяжите нужную
роль через Runtime; добавьте разрешающий Assignment; запустите тестовую задачу
и проверьте Agent Run и логи Job. Весь каталог находится на странице
`/orgs/:orgId/models`; для изменения каталога нужен `Admin` организации.
Точные поля, JSON примеры и ограничения приведены в подразделе 13.1.2.

Для внешнего клиента сначала настройте и проверьте MCP grant по разделу
[11.1–11.2](11-mcp-and-agents.md#111-подключение-и-аутентификация). Этот PAT
не является credential модели и не выдаёт разрешение на запуск managed Job.

### Ноутбук и частая смена Wi-Fi

Локальный single-node kubeadm-кластер dev-стенда нельзя привязывать к DHCP-
адресу Wi-Fi: после перехода в другую сеть старый адрес пропадает, и отказывают
etcd, kubelet и API server. Для него предусмотрен стабильный host-only адрес
`10.254.254.1/32` на loopback, поднимаемый systemd до kubelet. Он используется
как `InternalIP` узла и API endpoint для Pod'ов; host-local kubeconfig использует
`127.0.0.1`. Это не заменяет резервное копирование etcd.

Проверьте фактическую конфигурацию и запустите миграцию из корня репозитория:

```bash
bash scripts/migrate-local-k8s-stable-address.sh
```

Перед переключением скрипт сохраняет manifests и kubeconfig в
`/var/lib/minikube/egp-network-migration-*`, делает snapshot etcd и проверяет
его через `etcdutl`. Восстановление control plane из snapshot — отдельная
аварийная процедура; не удаляйте резервную копию после успешного запуска.
Платформенные Jobs получают адрес ноды из Kubernetes `InternalIP`, а не из
`hostname -I`, который может выбрать Wi-Fi или VPN-интерфейс непредсказуемо.
Миграционный скрипт намеренно не принимает произвольный стабильный IP: адрес
`10.254.254.1` должен совпасть с systemd-unit, kubelet, API server, etcd и
сертификатами. Изменение адреса — отдельная операторская миграция, а не
безопасный параметр командной строки.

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
| `APP_GIT_NODE_ADDRESS` | *(не задано)* | Только для `demo/run-demo.sh up`: адрес ноды, который использовать при формировании Git URL для Jobs. Если не задан, скрипт в Kubernetes-режиме берёт `InternalIP` первой ноды; иначе использует первый адрес `hostname -I`. Для удалённого кластера задайте `APP_GIT_CLONE_BASE_URL` напрямую — автоопределение адреса локальной ноды там не подходит. |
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

#### Что хранит Vault и что будет, если он потеряет ключ

Секреты платформы (ключи провайдеров моделей, учётные данные зеркал и реестров, секреты вебхуков) лежат в таблице `secret` в Postgres
в зашифрованном виде: каждое значение шифруется собственным ключом данных (DEK), а DEK оборачивается ключом шифрования ключей (KEK)
`platform-secrets-kek` в Transit-движке Vault. **Потеря KEK равна потере всех секретов**: шифртекст в базе остаётся, расшифровать его
нечем. Платформа в этом случае не падает, а сообщает «ключ не читается из SecretStore» там, где секрет понадобился (например, в проверке
модели), и запрос уходит без ключа.

Следствия для развёртывания:

- Vault должен хранить данные на постоянном носителе и пережить перезапуск Pod и узла. `vault server -dev` хранит всё в памяти и для
  этого не годится: на стенде 2026-10-13 перезапуск стёр KEK, `init-vault-transit.sh` создал новый, и потерялись **39 из 40**
  секретов таблицы `secret` (читается только заново введённый ключ DeepSeek).
- Резервная копия данных Vault так же важна, как резервная копия базы. Копия базы без копии Vault не восстанавливает секреты.
- Боевое развёртывание (не dev-стенд): Vault с реплицируемым хранилищем (Raft или Consul), авто-распечатка через облачный KMS или HSM,
  регулярные снимки (`vault operator raft snapshot save`) и проверенное восстановление из снимка; токен доступа платформы вместо
  `platform-dev-root-token`.

**Vault стенда (`k8s/dev-stack/vault.yaml`).** Файловое хранилище на томе `vault-data` (`/var/lib/platform-dev-stack/vault-data`).
Контейнер `bootstrap` при каждом запуске: инициализирует пустое хранилище (одна доля ключа; доля и корневой токен лежат в
`dev-stack-init.txt` на том же томе, поэтому это dev-уровень надёжности, а не боевой), распечатывает запечатанное, создаёт токен
`platform-dev-root-token`, включает `transit` и **один раз** создаёт KEK. Если KEK был создан раньше (есть файл-метка
`dev-stack-kek-created`), а теперь его нет, `bootstrap` **не создаёт новый**, а пишет ошибку в лог: молча созданный новый ключ и есть
то, как секреты терялись. Резервная копия стенда: остановить Pod `vault` и скопировать каталог `/var/lib/platform-dev-stack/vault-data`
целиком вместе с копией базы.

Проверка: `scripts/test-vault-persistence.sh` на настоящем образе Vault показывает, что KEK переживает перезапуск, Vault сам
распечатывается, а потерянный KEK не пересоздаётся (с ключом `--ephemeral` тест воспроизводит прежнее поведение dev-режима и обязан
упасть).

**Переход со старого dev-Vault на постоянный** (один раз; выполнен на стенде 2026-10-15; платформу не переключайте, пока не выполнен шаг 4).
Команды даны для rootless podman; `D` — каталог данных, `S` — каталог с конфигурацией, извлечённой из манифеста.

1. Каталог данных и том: `sudo install -d -m 700 -o "$USER" -g "$USER" /var/lib/platform-dev-stack/vault-data`; `kubectl apply -f k8s/dev-stack/persistent-volumes.yaml`.
2. Конфигурацию и скрипт берут из манифеста, чтобы не было второй копии: ConfigMap `vault-config` (`vault.hcl`, `bootstrap.sh`) и
   команда контейнера `vault` из `k8s/dev-stack/vault.yaml` (так извлекает их `scripts/test-vault-persistence.sh`). Новый Vault
   поднимают **рядом со старым на порту 18200**: старый dev-Vault уже занимает 8200 и свой кластерный порт 8201, поэтому 8201 как порт API
   использовать нельзя.

   ```bash
   D=/var/lib/platform-dev-stack/vault-data; S=<каталог с vault.hcl, bootstrap.sh, server.sh>
   podman run -d --name vault-stage --network host --cap-add IPC_LOCK -e VAULT_PORT=18200 -e VAULT_DISABLE_MLOCK=true \
     -v $D:/vault/file:z -v $S/vault.hcl:/vault/config/vault.hcl:z -v $S/server.sh:/server.sh:z docker.io/hashicorp/vault:1.18 sh /server.sh
   podman run -d --name vault-stage-boot --network host -e VAULT_PORT=18200 \
     -v $D:/vault/file:z -v $S/bootstrap.sh:/bootstrap.sh:z docker.io/hashicorp/vault:1.18 sh /bootstrap.sh
   ```

   `VAULT_DISABLE_MLOCK=true` нужен только здесь (rootless podman не даёт `mlock`; в Pod действует `IPC_LOCK`). Монтирования с `:z`, не `:Z`:
   общий каталог получает общую метку SELinux, иначе второй контейнер отнимает доступ у первого. В логе `vault-stage-boot` должны
   появиться «initializing», «unsealed», «created the platform token», «enabled the transit engine» и «created the key-encryption key».
3. Перенос ключей: `OLD_VAULT_ADDR=http://127.0.0.1:8200 OLD_VAULT_TOKEN=... NEW_VAULT_ADDR=http://127.0.0.1:18200 NEW_VAULT_TOKEN=... DATABASE_URL=...
   sh scripts/migrate-vault-kek.sh --dry-run`, затем то же без `--dry-run`. Перед этим сохраните копию `id, wrapped_dek` таблицы `secret`
   (откат: вернуть значения и старый Vault). Нечитаемые секреты скрипт перечисляет и не трогает: они потеряны, их нужно ввести заново
   (интерфейс Models для ключей провайдеров, реестров и зеркал; вебхуки и секреты развёртывания — их собственные страницы).
4. Замена, подряд после шага 3 (окно без Vault около 30 секунд, за это время секреты не читаются): `podman stop vault-stage-boot vault-stage`
   и `podman rm` обоих; `kubectl -n platform-dev delete deployment vault`; `kubectl apply -f k8s/dev-stack/vault.yaml`. Новый Pod находит
   инициализированное хранилище, сам распечатывается (лог `bootstrap`: «unsealed») и занимает порт 8200. Перезапуск сервера платформы не нужен.
5. Проверка:
   - ключ читается: проверка модели на деплойменте с перенесённым ключом возвращает `ok` без примечания «ключ не читается»;
   - переживает перезапуск: `kubectl -n platform-dev delete pod -l app=vault`, дождаться, пока старый Pod исчезнет и новый станет `2/2`
     (он сам распечатался), и повторить проверку модели; ключ шифрования остаётся версии 1 (`GET /v1/transit/keys/platform-secrets-kek`);
   - `scripts/test-vault-persistence.sh` и `scripts/test-migrate-vault-kek.sh` на одноразовых Vault.

Скрипты Vault (`scripts/migrate-vault-kek.sh`, `scripts/test-migrate-vault-kek.sh`, `scripts/test-vault-persistence.sh`) в репозитории без бита
исполнения: запускайте их как `sh scripts/<имя>.sh`.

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
| `APP_MCP_SESSION_KEEP_ALIVE_SECS` | `3900` | Сколько секунд MCP-сессия может не получать ни сообщений клиента, ни ответов инструмента. Вызов инструмента в полёте ничего из этого не шлёт, поэтому значение ограничивает и длительность одного вызова: при 300 с (умолчание rmcp) обрывался каждый вызов дольше пяти минут, например приёмка с холодной сборкой в validation Job, и Job удалялся вместе с ним. По умолчанию больше часового дедлайна validation execution. |
| `APP_AGENT_RUN_BUDGET_LOW_ACTIONS` / `APP_AGENT_RUN_BUDGET_MEDIUM_ACTIONS` / `APP_AGENT_RUN_BUDGET_HIGH_ACTIONS` | `100` / `50` / `10` | Максимум действий, оцениваемых политикой, для запуска (`Agent Run`, раздел 11.3) низкого/среднего/высокого риска — высокий риск дополнительно всегда требует подтверждения человеком. |
| `APP_AGENT_RUN_ALLOWED_PATH_GLOBS` | `**/src/**,**/tests/**` | Через запятую — какие пути разрешены для изменений низкого/среднего риска. Значение по умолчанию рассчитано на этот же монорепозиторий — для реального развёртывания задать под свою структуру исходников. |
| `APP_VALIDATION_IMAGE_ALLOWLIST` | пустая строка в `AppConfig` | Allowlist для `validate_proposed_change`, точное совпадение имени. Пустое значение означает отсутствие ограничения. Корневой `run-platform.sh` подставляет dev-список, включая локальный `rust-validation` image, если переменная не задана; Compose задаёт собственный набор. Вне dev явно указывать ограниченный список. |
| `APP_VALIDATION_POSTGRES_VECTOR_IMAGE` | *(не задано; профиль выключен)* | Операторский image для `services: [postgres-vector]`, только `registry/path@sha256:<64 hex digits>`. Репозиторий задаёт имя профиля, не образ. Kubernetes >=1.33 запускает disposable native sidecar; образ должен содержать PostgreSQL, vector/ltree, UID/GID 999 и утилиты preflight. Jenkins профиль не поддерживает. После настройки backend перезапускает оператор. См. 11.6.3. |
| `APP_KATA_RUNTIME_CLASS` | *(не задано)* | Имя `RuntimeClass` (`kata-qemu` в `k8s/kata-runtimeclass.yaml`) для реальной VM-изоляции `validate_proposed_change`. Не задано — Job идёт через обычный `runc` кластера. См. раздел 13.3. |
| `APP_BUILD_TASK_JENKINS_BASE_URL` / `APP_BUILD_TASK_JENKINS_JOB` | *(не задано)* | Jenkins-инстанс и job, которые реально исполняют `.platform/tasks.yaml`-задачу с `runner: jenkins` (раздел 11.6.2) — отдельные от `APP_JENKINS_BASE_URL` Dev-проверки (раздел 8.4), деплоймент может указывать на разные Jenkins. Не заданы — задача с `runner: jenkins` отклоняется явной ошибкой, а не тихо уходит на local. Job должен делать то, что показывает `demo/jenkins/Jenkinsfile.build-task.example`. Аутентификация к самому Jenkins (Basic/token) пока не реализована — подходит только для Jenkins без аутентификации. |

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
| `VITE_API_BASE_URL` | *(пусто — same origin)* | Префикс REST-вызовов. SPA вызывает same-origin `/api/*` — IAM-шлюз подставляет `Authorization` сам; пустое значение — норма, когда SPA раздаётся веб-слоем шлюза. Переопределяется только когда SPA обслуживается отдельно (например, Vite dev на своём порту). |
| `VITE_AUTH_BASE_URL` | *(пусто — same origin)* | Origin IAM-шлюза для входа/выхода (`/oauth2/start`, `/oauth2/sign_out`). |
| `VITE_SSH_CLONE_HOST` | `127.0.0.1:2233` | Host:port, показываемый для SSH clone URL. |
| `VITE_DEV_HTTPS` | `false` | HTTPS на Vite dev-сервере. В dogfood теперь не нужен: порт браузера слушает веб-слой шлюза с mkcert-сертификатом, Vite остаётся его upstream на отдельном порту (например, `5174`). |
| `VITE_API_PROXY_TARGET` | HTTP/HTTPS backend на `127.0.0.1:8080` | Цель same-origin `/api` proxy Vite — только для отладки SPA без шлюза (без аутентификации). |

Бывшие `VITE_KEYCLOAK_ISSUER`/`VITE_KEYCLOAK_CLIENT_ID` удалены: браузер больше не участвует в
OIDC (REQ-AUTH-001). Origin страницы должен совпадать с redirect URI клиента `platform-bff`
Keycloak; если host отличается (`localhost` вместо `127.0.0.1`, или наоборот), настройте Keycloak
client и фронтенд согласованно.

Опубликованный web-контейнер использует runtime-переменные `API_BASE_URL`, `AUTH_BASE_URL` и
`SSH_CLONE_HOST`: entrypoint генерирует `/config.json` при запуске контейнера. Это отличается
от `VITE_*`, которые Vite подставляет при сборке.

### IAM-шлюз (iam-proxy)

Компонент `iam-proxy/` + манифест `k8s/dev-stack/iam-proxy.yaml`, поднимается
`scripts/run-iam-proxy-k8s.sh up` и компонентом `iam-proxy` в `scripts/redeploy.sh`:

| Элемент | Значение |
|---|---|
| Веб-слой (nginx, TLS mkcert) | слушает `127.0.0.1:5173` — единственный слушатель порта браузера (REQ-AUTH-002) |
| oauth2-proxy (auth-only) | `127.0.0.1:4180`, наружу не выставлен; cookie-сессия `HttpOnly`/`Secure`/`SameSite=Lax`, `cookie_refresh=1m` (обязательно меньше срока жизни access token Keycloak — 300 с по умолчанию) |
| Клиент Keycloak | `platform-bff` — конфиденциальный, PKCE S256, redirect `https://127.0.0.1:5173/oauth2/callback`; `platform-web` остался только как e2e-клиент набора `web/e2e` |
| Переменные скрипта | `IAM_PROXY_PUBLIC_PORT`, `IAM_PROXY_SPA_UPSTREAM` (по умолчанию Vite dev `127.0.0.1:5174`), `IAM_PROXY_TLS_DIR` |

**Операционное правило для Keycloak dev-stack (найдено живьём 2026-12-07):** под Keycloak переживает
рестарты контейнера — H2-БД живёт в поде, а `--import-realm` импортирует **только в пустую БД**.
Изменения в `keycloak/realm-export.json` сами по себе на живой realm **не попадают** (и конфигмап
обновить недостаточно). Применять их на живом realm нужно partial-импортом:

```sh
TOK=$(curl -s http://127.0.0.1:8081/realms/master/protocol/openid-connect/token \
  -d grant_type=password -d client_id=admin-cli -d username=admin -d password=admin \
  | grep -o '"access_token":"[^"]*"' | cut -d'"' -f4)
python3 -c "import json; r=json.load(open('keycloak/realm-export.json')); \
  p={k:r[k] for k in ('realm','enabled','clients','users','clientScopes','defaultDefaultClientScopes') if k in r}; \
  p['policy']='OVERWRITE'; json.dump(p, open('/tmp/pi.json','w'))"
curl -s -X POST http://127.0.0.1:8081/admin/realms/platform/partialImport \
  -H "Authorization: Bearer $TOK" -H 'Content-Type: application/json' --data-binary @/tmp/pi.json
```

Пока realm-изменения не применены, вход показывает «Client not found» (клиента `platform-bff` нет
в живом realm — его auto-recovery SPA честно подсвечивает).

Машинные клиенты (MCP, PAT, git-over-HTTPS, workers) идут на бэкенд `:8080` напрямую и **не**
через шлюз: MCP-клиенты — `https://127.0.0.1:8080/mcp` с PAT Bearer (старый путь через порт
браузера перестаёт работать: шлюз strip'ает входящий `Authorization`). Реализация шлюза
заменяема (любой BFF-шлюз с тем же контрактом); перенос конфигурации на другую реализацию —
перевод `iam-proxy/` на её формат, контракт REQ-AUTH-001…004 не меняется.

### Managed-agent controller и worker

Параметры ниже относятся к `scripts/run-agent-controller-k8s.sh` и
`k8s/dev-stack/agent-controller.yaml`, а не к серверному `AppConfig`.
Скрипт собирает образы, импортирует их в containerd ноды кластера, обновляет
ConfigMap/Secrets и перезапускает Deployment; новые значения применяются
после rollout.

| Переменная | Обязательность / значение скрипта | Назначение |
|---|---|---|
| `APP_AGENT_CONTROLLER_TOKEN` | обязательна | PAT controller вида `human` (не агентский) администратора организации, чьи Run он запускает: платформа выдаёт учётные данные реестра образа только такому токену, а агентскому отвечает `403 only a person may receive registry pull credentials`, и тогда Run не стартует (`pull_secret_failed`). Хранится в Kubernetes Secret; не помещать в командную историю или репозиторий. |
| `APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL` | обязательна | Отдельный секрет controller/server не короче 32 байт для подтверждения identity и остановки managed Job. Скрипт передаёт его controller; то же значение задаётся серверу как env var. |
| `APP_WORKER_REPOSITORY_URL` | обязательна | Git URL репозитория для worker checkout. |
| `APP_WORKER_BASE_REF` | `master` | Базовая ветка checkout. |
| `APP_WORKER_MODEL_URL` | обязательна | OpenAI-compatible endpoint, достижимый из pod. |
| `APP_WORKER_MODEL_ID` | `qwen2.5-coder:1.5b-instruct` | Идентификатор модели для API-вызовов. |
| `APP_WORKER_MODEL_TOOL_CALL_MODE` | `standard` | Режим декодирования tool calls. Для Ollama JSON-content укажите `ollama-json-content`, если модель/сервер требуют его. |
| `APP_WORKER_MODEL_API_KEY` | обязательна | API credential. Скрипт записывает его в Kubernetes Secret `agent-worker-model-credentials`; для локального Ollama допустима непустая фиктивная строка, если endpoint игнорирует ключ. |
| `APP_WORKER_CHECK_COMMAND` | обязательна | Команда проверки checkout. |
| `APP_WORKER_TASK_PROMPT` | пусто | Дополнительная инструкция worker; не секрет. |
| `APP_WORKER_ALLOWED_COMMANDS` | `cargo,git` | Разрешённые команды worker. Ограничить до нужд проекта. |
| `APP_WORKER_VALIDATION_IMAGE` | пусто | Образ validation Job, в котором платформа запускает объявленные проверки задачи на базовом коммите попытки (`prove_task_evidence`). Нужен, если сценарии требований задачи несут `acceptance: required` и `verify`; без него такая попытка завершается ошибкой окружения. Образ должен быть в `APP_VALIDATION_IMAGE_ALLOWLIST`, если список задан. |
| `APP_WORKER_EVIDENCE_TEST_COMMAND` | пусто (`cargo test -p {package} {name}`) | Как worker запускает тест доказательства, который попытка написала и назвала сама. `{package}` и `{name}` подставляются. Первая программа должна быть в `APP_WORKER_ALLOWED_COMMANDS`. |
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
| `APP_WORKER_COMPILE_CHECK_COMMAND` | пустая | Фиксированная команда проверки компиляции для coding-цикла (REQ-MAR-015): доходит до Job как `AGENT_WORKER_COMPILE_CHECK_COMMAND`, переопределяется репозиторием (`compile_check_command` в `.platform/agent.yaml`). Модель зовёт её инструментом `workspace__check_compilation` без аргументов; пустое значение — воркер отказывает инструменту с причиной. Не зависит от `APP_WORKER_CHECK_COMMAND` (это полный прогон проверки, а не фидбек компиляции). |
| `AGENT_CONTROLLER_NAMESPACE` | `platform-dev` | Namespace ресурсов скрипта. |
| `AGENT_CONTROLLER_IMAGE` / `AGENT_WORKER_IMAGE` | локальные `:dev` образы | Теги образов для сборки и импорта в Kubernetes. |
| `AGENT_WORKER_CAPABILITIES` | `mvp,managed-agent-execution` | Capability labels профиля, список через запятую. |

Скрипт создаёт локальные образы и Kubernetes workload, но текущий каталог
поставщиков/профилей/моделей после bootstrap хранится в БД и редактируется в
`/orgs/:orgId/models`; это не ConfigMap-only настройка. Подробные типы сущностей,
примеры и ограничения приведены в подразделе 13.1.2.

### 13.1.2. Поставщики, модели, профили агента, runtime и skills

Эти настройки относятся к управляемому пулу. Страница
`/orgs/:orgId/models` доступна администратору организации; изменения создают
новую версию сущности и попадают в аудит. Каталог в БД — источник истины для
новых запусков. Bootstrap JSON из `scripts/run-agent-controller-k8s.sh` нужен
для первичного наполнения/совместимости, а не для каждой смены модели.

Разделяйте сущности:

| Сущность | Что определяет | Пример |
|---|---|---|
| Provider | OpenAI-compatible endpoint и ссылка на API credential | Ollama, внутренний LiteLLM, облачный gateway |
| Deployment | Конкретная модель (`model_id`), протокол совместимости, capabilities, skills и concurrency | `qwen2.5-coder:7b-instruct` |
| Registry | Адрес OCI-registry организации, секрет с учётными данными, фильтры поиска образов (раздел 13.1.3) | registry стенда `stand` |
| Образ | Ссылка `<host>/<repo>@sha256:…` в registry организации, роли и теги стека (раздел 13.1.3) | `custom-demo` |
| Agent profile | Образ worker (выбирается из образов организации), capabilities, изоляция, ресурсы и deadline | coding-worker на образе `managed-agent-worker` |
| Runtime | Связку версии профиля, роли, deployment, приоритета, concurrency и разрешённых сетей | роль `coding` → профиль + модель |
| Assignment | Где профиль разрешён или запрещён | организация или конкретный repo |
| Skillset | Версионируемые заметки и список имён MCP tools для моделей | общий набор `rust-review` |

Слова «скилл» используются здесь для разных механизмов — не смешивайте их:

| Механизм | Где хранится | Как влияет |
|---|---|---|
| `Deployment.skills` / Skillset | Организационный model catalog | Формирует подсказки и список MCP tools, которые показываются модели внутри managed Job. Это не разрешение на вызов: фактический список сужают ACL, grant и policy. |
| `AgentTask.skill_tags` | Задача репозитория | Метки для harness/controller, например `coding` или `review`; сервер проверяет только формат метки и сам не загружает по ней файл skill. |
| Skills внешнего Claude/Codex | Конфигурация и файлы самого клиента | Загружаются клиентом по его правилам. Платформа не синхронизирует их с Skillset каталога. |

Изменение моделей, профиля или Skillset каталога не перенастраивает внешний
Claude Code/Codex и не меняет MCP grant. Внешний клиент получает только MCP
tools, разрешённые его токену и ACL.

Пример настройки из UI:

1. В **Providers** добавьте endpoint. Пример тела сущности для облачного
   OpenAI API (при создании задайте slug `openai-api`; API key вводится
   отдельным полем формы и в body не включается):

   ```json
   {
     "display_name": "OpenAI API",
     "kind": "openai-compatible",
     "base_url": "https://api.openai.com/v1",
     "secret_ref": {"store": "platform", "name": "openai-key", "version": 1},
     "external": true,
     "enabled": true
   }
   ```

   Для локального Ollama создайте отдельный Provider со slug `ollama-local` и
   URL из сети Kubernetes, например
   `http://qwen-ollama.platform-dev.svc.cluster.local:11434/v1` (точное имя
   Service проверьте через `kubectl -n platform-dev get svc`). Для внешнего
   OpenAI-compatible gateway используйте его URL, доступный из Pod'ов, и
   корректный TLS. Выберите credential из SecretStore или введите ключ; сам
   ключ не читается обратно через API. Внешний endpoint требует отдельного
   подтверждения в UI. Значения `openai-api` и `ollama-local` — разные slug'и
   двух Provider; deployment должен ссылаться ровно на slug выбранного
   Provider.
2. В **Deployments** создайте запись, например:

   ```json
   {
     "provider": "ollama-local",
     "model_id": "qwen2.5-coder:7b-instruct",
     "compatibility_profile": "ollama-json-content-v1",
     "capabilities": ["tool_calling", "streaming"],
     "max_concurrency": 1,
     "skills": {"max_chars": 4000, "form": "json-call"},
    "enabled": false
   }
   ```

   Для облачного Provider выше deployment указывает `provider: "openai-api"`,
   `compatibility_profile: "openai-chat-completions-v1"` и точный `model_id`,
   который разрешён вашим API account. Для Ollama оставьте показанные
   `ollama-local` и `ollama-json-content-v1`.

   **Предел молчания модели.** Необязательное поле `request_timeout_seconds` (в форме — «Предел молчания модели, секунд») —
   сколько секунд worker ждёт, пока эта модель пришлёт хоть какие-нибудь байты ответа, прежде чем бросить запрос. Без
   поля действует 180 с. Допустимы целые числа от 10 до 3600. Поднимайте его для модели, которая думает минутами до первого токена;
   поле принадлежит deployment, поэтому у каждой модели свой предел, а советник (advisor) использует предел своего deployment. Значение
   доходит до Job'а как `AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS` (для советника — `AGENT_WORKER_ADVISOR_REQUEST_TIMEOUT_SECONDS`) и
   действует для Job'ов, созданных после сохранения; идущий Job предел не меняет. Сервер и контроллер обновляются вместе: контроллер
   отвергает ленту с незнакомым полем.

   **Предохранитель deployment.** Необязательное поле `provider_circuit_breaker` с двумя числами: `failure_threshold` (от 1 до 100,
   в форме — «временных отказов подряд до открытия») и `cooldown_seconds` (от 1 до 3600, «пауза, секунд»). Нужны оба числа или ни одного;
   без поля предохранителя нет. Предохранитель общий для всех задач, ролей и версий этого deployment; пороги читаются из текущей версии.
   Таймаут, ошибка соединения и временный HTTP-отказ провайдера (408, 429, 5xx) поднимают серию, успешный ответ её обнуляет; отказы 400, 401,
   403 и отказ по бюджету серию не трогают. На пороге предохранитель открывается: deployment ставится на паузу (`deployment_paused` в ожидании
   задач), а `model-requests/admit` отвечает `429 deployment_circuit_open` с `retry_at` — это не обращение к модели и не тратит попытки
   задачи. По окончании паузы ровно один запрос получает probe-разрешение и идёт к модели (`probe_deadline_seconds` в ответе admit, 300 с — по
   истечении worker обрывает запрос как временный отказ); остальные ждут. Успех probe закрывает предохранитель, временный отказ открывает его
   снова на полную паузу. Потерянный probe (worker умер, ответ не пришёл) теряет разрешение по истечении 300 с, следующий запрос получает
   новое. Кнопка «Продолжить сейчас» у ожидающей задачи снимает паузу deployment и вместе с ней закрывает предохранитель этого deployment для всех его задач и обнуляет серию; ожидание из-за открытого предохранителя показано в строке задачи с пояснением в подсказке.

   `provider` — slug Provider; `model_id` — имя модели, известное API,
   например Ollama tag. `compatibility_profile` должен поддерживаться
   worker'ом; `ollama-json-content-v1` предназначен для соответствующего
   формата tool calls, а не для всякого OpenAI-compatible API. Сначала нажмите
   **Verify**: наличие `/v1/models` само по себе не доказывает правильный tool
   calling. Включайте deployment только после успешной проверки либо явного
   аудируемого принятия риска с причиной.
3. Настройте `skills` либо выберите Skillset. Встроенные tool cards
   генерируются из реестра MCP, фильтруются по полномочиям конкретного запуска
   и ограничиваются `max_chars`. `form: "json-call"` форматирует пример вызова
   как JSON для моделей, использующих этот режим; `form: "native"` оставляет
   нативные tool-call инструкции. Это подсказки модели, а не ACL. `skills.set`
   нельзя совмещать с `skills.notes` или `skills.tools` в одной deployment.
4. В **Agent profiles** задайте стабильный slug, `display_name` и `purpose`,
   `ready`, `capabilities`, `allowed_tools`, `isolation`, digest worker image,
   service account, CPU/RAM limits и deadline. Профиль с `isolation: "kata"`
   требует реально доступный Kata runtime; он не должен незаметно
   понижаться до обычного контейнера. `ready` — операторский readiness gate,
   не результат проверки модели. В профиле также задаются пределы итераций:
   `max_attempts` (по умолчанию 3), `escalation_depth` (0 или 1, по умолчанию
   1) и `advisor_consultations_per_attempt` (по умолчанию 1). Роль профиля
   отдельно назначается Runtime (`explore`, `coding` или `propose`); профиль
   сам по себе роль не выбирает. Форма, которую сохраняет страница:

   ```json
   {
     "display_name": "Coding worker",
     "purpose": "Выполняет задачи разработки",
     "ready": true,
     "capabilities": ["mvp", "managed-agent-execution"],
     "allowed_tools": [],
     "isolation": "standard",
     "image": "managed-agent-worker",
     "service_account": "managed-agent-worker",
     "cpu_limit": "2",
     "memory_limit": "8Gi",
     "deadline_seconds": 1800,
     "max_attempts": 3,
     "escalation_depth": 1,
     "advisor_consultations_per_attempt": 1
   }
   ```
5. В **Runtimes** свяжите точную версию профиля с ролью `coding`, `explore` или
   `propose`, deployment, `priority`, `max_concurrency` и `allowed_networks`:

   ```json
   {
     "profile_id": "coding-worker",
     "profile_version": 1,
     "role": "coding",
     "deployment": "qwen-coder",
     "priority": 100,
     "max_concurrency": 1,
     "allowed_networks": ["platform-api", "model-endpoint"],
     "enabled": true
   }
   ```

6. В **Assignments** разрешите профиль организации или конкретному
   репозиторию; при необходимости добавьте более узкий `deny`. Assignment не
   выдаёт ACL к репозиторию — права платформы и run policy проверяются отдельно.
   Подбор учитывает capabilities, готовность, isolation и лимиты.

   Например, разрешить coding-профиль одному репозиторию:

   ```json
   {
     "profile_id": "coding-worker",
     "profile_version": 1,
     "scope": {"kind": "repository", "repo_id": "<repository UUID>"},
     "effect": "allow",
     "enabled": true
   }
   ```

После настройки запустите задачу и проверьте, что появился Agent Run с
ожидаемыми `profile_id`, `profile_version`, `deployment_id` и ролью. Если
профиль не выбран, сначала проверьте: профиль `ready`, deployment `enabled`
и verified, Runtime включён для нужной роли, Assignment разрешает именно
этот repository/org, а capabilities задачи входят в capabilities профиля.
Детали исключения controller видны в сообщении `NoEligibleProfile`/логах
reconcile.

Skillset содержит, например, `notes: "Для Rust сначала проверьте..."` и
`tools: ["mcp__get_file_content", "mcp__get_repo_tree"]`. Имена сверяются с
реестром; неизвестные отклоняются. Правка Skillset создаёт версию и влияет на
следующие Job'ы, уже запущенный run остаётся на выданной конфигурации. Skillset
содержит только заметки и имена tools; форма и бюджет остаются у Deployment.
Например, body Skillset — `{"notes":"Для Rust сначала проверьте...", "tools":["mcp__get_file_content"]}`.
Assignment body содержит `profile_id`, `profile_version`, `scope`, `effect`
(`allow`/`deny`) и `enabled`; scope имеет вид
`{"kind":"organization","organization_id":"<org UUID>"}` либо
`{"kind":"repository","repo_id":"<repo UUID>"}`.

REST-каталог находится под `/orgs/{org_id}/model-catalog`: создание — `POST`
с `{kind, slug, body}`, новая версия — `PUT /model-catalog/{entity_id}` с
`{expected_version, body}`, проверка Deployment —
`POST /model-catalog/{id}/verify`. Секреты меняются отдельным маршрутом
`/orgs/{org_id}/model-catalog-secrets/...`. Для обычной настройки используйте
UI: он проводит подтверждение внешнего Provider и проверку Deployment.

Страница **Models and providers** (`/orgs/:orgId/models`) предлагает в списках выбора (deployment и профиль Runtime, провайдер
deployment, advisor и набор навыков профиля, профиль назначения) только то, что можно выбрать: **включённые** сущности (для
профиля — **готовые**) и не удалённые. Выключенное остаётся в своём разделе страницы, чтобы его можно было включить, но в списки
выбора не попадает. Если выбрать нечего, под списком подсказка («нет включённых deployment», «нет готовых профилей»). Значение,
которое уже держит существующая сущность, остаётся видимым подписью «(currently switched off)» или «(deleted)»; выбрать его снова
нельзя, выбрать другое можно из доступных.

**Удаление.** У каждой строки (провайдер, deployment, набор навыков, Runtime, профиль, назначение) есть «Удалить» с подтверждением:
`DELETE /model-catalog/{id}` (нужна роль `Admin` в организации, только человек). Удаление мягкое: сущность получает новую версию
с `deleted: true`, скрывается из списков (`GET /orgs/{id}/model-catalog` по умолчанию, `?include_deleted=true` показывает),
версии и история остаются, читать по идентификатору можно. Пока на сущность ссылаются неудалённые сущности (провайдер ← deployment,
deployment ← Runtime, профиль ← Runtime и назначение) или идёт run на её профиле или deployment (`running`, `waiting_human` или `created` не старше 24 часов; брошенный `created` старше суток не считается), платформа отвечает 409 с перечнем
ссылающихся, а страница показывает его. Назначение удаляется без условий. Новый Runtime или назначение на удалённую сущность
создать нельзя (409). Слаг удалённой сущности остаётся занятым.

#### Локальная модель или облачный API — managed worker

Managed worker сейчас вызывает OpenAI-compatible Chat Completions endpoint.
Локальная Ollama и внутренние gateways подходят, если endpoint достижим из
Job'а, поддерживает нужный формат tool calls и проходит Verify. Аналогично
можно настроить OpenAI API или gateway к нему: Provider указывает на
совместимый endpoint, Deployment содержит точный model ID, API key хранится
как секрет. Совместимость с Anthropic API напрямую не предполагается: нужен
OpenAI-compatible gateway/adapter и успешная проверка вызова инструментов.
Нативные Claude Code/Codex, подключённые к платформе по MCP, — другой вид
внешнего агента: они не становятся managed-worker Deployment и не
настраиваются этими профилями. ChatGPT UI потребует OAuth-поддержку платформы;
текущая граница описана ниже.

#### Внешний агент: Claude Code и Codex через MCP

Для внешнего клиента выпустите отдельный минимально ограниченный PAT:
укажите `repo_ids`, `tool_allowlist` и при необходимости `path_globs`.
Не используйте PAT controller или worker. `demo/mcp_stdio_bridge.py`
переводит локальный stdio MCP клиента в Streamable HTTP `/mcp` и передаёт PAT.
Секрет должен поступать из защищённого хранилища/окружения пользователя, не
из закоммиченного файла. Конфигурация Codex:

   ```toml
   # ~/.codex/config.toml
   [mcp_servers.enterprise_git_platform]
   command = "python3"
   args = ["/path/to/EnterpriseGitPlatform/demo/mcp_stdio_bridge.py"]
   env = { EGP_MCP_URL = "https://localhost:5173/api/mcp", EGP_MCP_BEARER_TOKEN = "<PAT>", EGP_MCP_INSECURE_TLS = "true" }
   ```

Значение `<PAT>` здесь — только заглушка: вставляйте секрет из защищённого
хранилища клиента. TOML `env` здесь передаёт буквальное значение, а не путь к
секрету; не рассчитывайте на env-подстановку без подтверждённой поддержки
конкретной версии Codex. Если токен приходится хранить в конфиге, используйте
отдельный ограниченный PAT, права файла `0600`, исключите его из Git и
планируйте ротацию.
`EGP_MCP_INSECURE_TLS=true` разрешён только для локального dev endpoint с
self-signed сертификатом; для доверенного HTTPS задайте `false`. Защитите
пользовательский конфиг правами `0600`, не коммитьте его и не вставляйте PAT
в аргументы процесса.

Claude Code умеет подключаться к Streamable HTTP напрямую. Для доверенного
HTTPS endpoint используйте transport `http` и заголовок Bearer. Выдайте
отдельный короткоживущий PAT с минимальными `repo_ids` и `tool_allowlist`;
значение переменной окружения подставится shell-командой и будет сохранено в
локальной конфигурации Claude, поэтому не используйте долгоживущий PAT:

```bash
export EGP_MCP_PAT='<короткоживущий PAT>'
claude mcp add --transport http --scope user \
  enterprise-git-platform https://git.example.com/mcp \
  --header "Authorization: Bearer ${EGP_MCP_PAT}"
claude mcp list
```

Более безопасный вариант в актуальном Claude Code — хранить токен в локальном
секрет-хранилище, а в конфигурации оставить `headersHelper`. Helper должен
выводить JSON объект заголовков и получать короткий токен из секрет-хранилища:

```json
{
  "mcpServers": {
    "enterprise-git-platform": {
      "type": "http",
      "url": "https://git.example.com/mcp",
      "headersHelper": "/usr/local/bin/egp-mcp-auth-headers"
    }
  }
}
```

Добавьте запись командой `claude mcp add-json` в user scope или поместите её
в пользовательскую конфигурацию Claude Code. Подробности транспорта и
`headersHelper` зависят от версии клиента — см. [официальное руководство
Claude Code MCP](https://code.claude.com/docs/en/mcp). Для локального
self-signed dev endpoint можно оставить stdio bridge
`demo/mcp_stdio_bridge.py` из примера Codex выше и поставить
`EGP_MCP_INSECURE_TLS=true`; не используйте отключённую проверку TLS вне
локального стенда. Claude Desktop и Claude Code используют разные места
хранения настроек; сверяйтесь с документацией выбранного клиента.
В Claude Code проверьте `/mcp`, затем попросите вызвать
`get_working_agreement` для repository ID: это подтверждает подключение,
аутентификацию и доступ к нужному репозиторию.

#### ChatGPT: текущая граница интеграции

В текущей версии платформы MCP `/mcp` принимает платформенный PAT в заголовке
`Authorization: Bearer ...`; OAuth 2.1 discovery и пользовательский OAuth
flow для MCP не реализованы. ChatGPT custom MCP apps требуют выбрать
поддерживаемый механизм аутентификации, а для защищённого пользовательского
доступа OpenAI описывает OAuth 2.1; произвольный PAT клиента передать нельзя.
Поэтому **прямое подключение ChatGPT к защищённому MCP платформы сейчас не
поддерживается**. Не обходите это выключением авторизации или созданием
анонимного endpoint.

Когда платформа добавит OAuth для MCP, настройка в ChatGPT будет выглядеть
так: администратор включает Developer mode; затем открыть **Settings → Apps →
Create**, указать `https://<публичный-host>/mcp`, выбрать OAuth, пройти
авторизацию и проверить обнаруженный список tools. Названия пунктов и
доступность Developer mode зависят от тарифа/workspace (сейчас custom MCP
apps доступны на Business, Enterprise и Edu); см. [официальное
руководство OpenAI по подключению и тестированию MCP
app](https://developers.openai.com/plugins/deploy/connect-chatgpt) и
[требования к OAuth](https://developers.openai.com/plugins/build/auth).

Пока OAuth не реализован, OpenAI-модель можно использовать **внутри managed
worker** через Provider с `https://api.openai.com/v1`, API key и точным model
ID (см. предыдущий подраздел); это не подключает пользовательский ChatGPT
к репозиторию. Внешний собственный клиент на OpenAI Responses API также может
вызывать remote MCP с Bearer token на своей серверной стороне, но это уже
самостоятельное приложение с собственным хранением PAT и политикой доступа,
не настройка ChatGPT UI.

Profile организации и MCP PAT — разные уровни. Profile выбирает controller
для управляемого Job; внешний Claude/Codex действует как MCP caller и
ограничивается PAT, обычными ACL и policy. Подключение ChatGPT UI появится
только после поддержки OAuth на платформе. `AGENTS.md`, Codex `config.toml`,
Claude `CLAUDE.md`/settings, MCP server config и skills клиента принадлежат
самому внешнему агенту и не загружаются автоматически в каталог платформы.
Platform Skillsets/model skills — отдельные подсказки managed worker; не
кладите туда секреты или разрешения: права задаются ACL/policy/allowlists.

### 13.1.3. Registry и образы агентов

Образы, в которых запускаются managed Job'ы, — данные организации, а не настройка платформы. Страница
`/orgs/:orgId/models` (администратор организации) имеет два раздела, которых нет в разделе 13.1.2:
**«Registry образов»** и **«Образы агентов»**. Адреса registry нет ни в коде, ни в общей конфигурации платформы:
registry стенда и внешние registry заводятся одинаково и в любом числе.

**Registry.** Кнопка «Добавить» в разделе «Registry образов». Поля формы:

| Поле | Что значит |
|---|---|
| Идентификатор | slug registry, например `stand`; после создания не меняется. Слаги registry и образов сейчас общие для всей платформы (в отличие от deployment): второй организации нужен свой slug |
| Название | отображаемое имя |
| Адрес | например `https://registry.corp:5000`; хост ссылки каждого образа обязан совпасть с хостом этого registry |
| Учётные данные | секрет платформы со значением `user:password` (Basic); без секрета registry читается анонимно |
| Registry выдаёт токен | переключатель для registry, который отвечает `401` с `WWW-Authenticate: Bearer` (GHCR, Docker Hub, Harbor); включает три поля ниже, см. «Registry с токеном» |
| Как получить токен | `basic` (`GET` к службе токенов с `user:password` из секрета registry в заголовке), `oauth2` (`POST` формы с теми же учётными данными в теле, пункт «OAuth2: POST с пользователем и паролем из секрета») или `anonymous` (без учётных данных, для публичных образов) |
| Адрес службы токенов | `login_url`, например `https://harbor.corp/service/token?service=harbor-registry`; обязателен, пока переключатель включён |
| Поле ответа с токеном | `token_field`, поле JSON-ответа службы, в котором лежит токен; пусто — `token` (для `oauth2` — `access_token`) |
| Репозитории для поиска | шаблоны, по одному в строке, например `agents/*`; при выключенном каталоге — точные имена репозиториев |
| Шаблон тегов | регулярное выражение, например `^1\.`; пусто — любые теги |
| Registry отдаёт список репозиториев (`_catalog`) | выключите для registry без `_catalog`: тогда ищутся только перечисленные имена |
| Из этого registry можно регистрировать новые образы | флаг «включён» |

Выключенный registry не принимает новых образов и не отключает уже зарегистрированные. Registry, на который
ссылается образ, удалить нельзя.

**Registry с токеном (REQ-ARI-009).** Registry без токена работает по Basic, как раньше. GHCR, Docker Hub и Harbor на запрос
отвечают `401` с вызовом `Bearer`: токен надо взять у отдельной службы токенов. Адрес этой службы **администратор пишет в настройках
registry**; платформа не берёт его из ответа registry, потому что это был бы адрес, выбранный чужим сервером, на который она отправила бы
пароль. Получив `401` с `Bearer`, платформа обращается к «Адресу службы токенов» и берёт токен из «Поля ответа с токеном»:

- `basic`: `GET` на адрес, `user:password` из секрета registry в заголовке `Authorization: Basic`; `scope` из вызова registry добавляется
  в адрес, если его там нет;
- `oauth2`: `POST` на адрес с формой `application/x-www-form-urlencoded`: `grant_type=password`, `username`, `password`, `service`,
  `client_id=enterprise-git-platform`, `scope`. Пароль идёт только в теле формы, не в адресе и не в заголовке. Поле `service` — имя из
  вызова registry (`service=` в его `WWW-Authenticate`), а если там его нет — значение `service` из адреса службы; адрес службы от этого
  не меняется. Поле токена по умолчанию `access_token`;
- `anonymous`: `GET` без `Authorization`.

Затем платформа повторяет запрос к registry один раз с `Authorization: Bearer`. Так работают проверка образа, «Найти образы»,
регистрация по тегу и «Проверить». Запуск Job'а токены не затрагивает: kubelet проходит их сам по тому же секрету `user:password` (раздел
«Учётные данные registry для Job'а» ниже).

*Кэш токенов.* Выданный токен хранится в памяти процесса сервера, не на диске, не в базе и не в логах, и повторные вызовы в его срок не
обращаются к службе. Правила:

| Что | Значение |
|---|---|
| Срок | `expires_in` из ответа службы, а если его нет — 60 секунд; не больше 300 секунд; минус запас 10 секунд. Токен со сроком не больше запаса (`expires_in` ≤ 10) не хранится |
| Размер | не больше 256 записей; при переполнении сначала уходят истёкшие, затем самые старые |
| Ключ | registry, адрес службы, поле токена, тип входа, пользователь, **SHA-256 пароля** и область (`scope`). Пароля в ключе нет; у `anonymous` учётных данных в ключе тоже нет. Поэтому токен не отдаётся для другой области, другого пароля, другого адреса службы или другого типа входа: после смены пароля в секрете registry берётся новый токен |
| Когда запоминается | только после того, как registry принял токен |
| Registry отверг хранимый токен | токен забывается, берётся один новый, вызов повторяется один раз; цикла повторов нет |
| Перезапуск сервера | кэш пуст; несколько экземпляров сервера не делят кэш |

Токены не попадают в логи и тексты ошибок.

Проверки при сохранении registry (сервер отказывает с названием поля): три поля задаются вместе; тип входа — `basic`, `oauth2` или `anonymous`; `basic` и `oauth2` требуют секрет registry (они отправляют его службе токенов);
адрес начинается с `http://` или `https://`, не содержит пользователя и пароля (они берутся только из секрета; форма останавливает
такой адрес ещё до сохранения, для `oauth2` тоже), пробелов и `#`; `http` допустим, только если сам registry по `http`; в имени поля токена только буквы,
цифры и `_-.`.

Примеры настроек:

| Registry | Адрес | Как получить токен | Адрес службы токенов | Поле |
|---|---|---|---|---|
| Docker Hub, публичные образы | `https://registry-1.docker.io` | `anonymous` | `https://auth.docker.io/token?service=registry.docker.io` | `token` |
| GHCR, публичные образы | `https://ghcr.io` | `anonymous` | `https://ghcr.io/token?service=ghcr.io` | `token` |
| GHCR или Docker Hub, частные образы | как выше | `basic`, секрет `user:<токен доступа>` | как выше | `token` |
| Harbor | `https://harbor.corp` | `basic`, секрет `robot$имя:<секрет>` | `https://harbor.corp/service/token?service=harbor-registry` | `token` |

На живых службах проверены анонимные токены Docker Hub и GHCR (манифест публичного образа совпал с независимым `curl`,
`docs/evidence/2026-10-09-registry-bearer-auth-live.md`). Путь `basic` проверен на настоящем `distribution` с `REGISTRY_AUTH=token` и
службой токенов в тесте; тем же способом проверен `oauth2` (манифест, каталог и теги читаются через `POST`, пароль виден только в теле формы, `GET` на службу не уходит) и кэш токенов. `oauth2` на живой службе (Docker Hub, GHCR, Harbor) не проверялся. Harbor на живом экземпляре не проверялся: его адрес службы и параметры (`service`, при необходимости
`client-id`, `offline_token=true`) пишутся в адрес так, как их требует ваш Harbor.

Что говорит отказ (все тексты проверены тестами на настоящем `distribution` со службой токенов в тесте):

| Отказ | Что исправить |
|---|---|
| `registry … wants a token from a token service: set login_type and login_url in the settings of the registry` | registry требует токен, а в его настройках нет адреса: включите «Registry выдаёт токен», задайте тип и адрес |
| `token service <хост> rejected the credentials of the registry` | служба токенов отклонила учётные данные из секрета (`basic`, `oauth2`): проверьте секрет, тип входа и адрес службы |
| `token service <хост> gave no token to an anonymous login: the repository is private, or the registry needs credentials (login_type basic)` | служба не дала токен без учётных данных (`anonymous`): образ закрытый, переключите «Как получить токен» на `basic` или `oauth2` и задайте секрет |
| `token service <хост> did not answer: …` | службы по адресу нет или она недоступна: проверьте адрес |
| `token service <хост> answered without the field <имя> (token_field of the registry)` | в ответе нет такого поля: укажите поле, в котором служба кладёт токен (бывает `token` или `access_token`) |
| `registry … did not accept the token of the token service (does it give the scope …?)` | registry отверг токен: у учётной записи нет прав на репозиторий, или служба выдала токен без нужной области; токен не запрашивается повторно |
| `token service <хост> answered <код>` | служба ответила ошибкой, не `401` и не `200` |
| `token service <хост> needs credentials: set a secret on the registry` | для `basic` у registry нет секрета |

**Образ.** Образ — ссылка вида `<host>/<repository>@sha256:<digest>`: только digest, тег как ссылка не принимается.
Платформа при сохранении спрашивает registry, есть ли такой манифест, и записывает `verified_digest` и время проверки.
Два способа завести образ:

1. **Поиск и выбор.** У registry кнопка «Найти образы» показывает репозитории и теги, отобранные фильтрами registry.
   Поиск ограничен 200 репозиториями и 100 тегами на репозиторий и сообщает, что результат усечён. Выбор тега открывает
   форму регистрации; сервер сам определяет, на какой digest указывает тег, и сохраняет **этот digest**. Тег остаётся
   только справкой (`source_tag`): если его потом перенесут в registry, зарегистрированный образ не изменится.
2. **По ссылке.** «Добавить по ссылке» принимает готовую ссылку с digest; тег тут не работает.

Поля образа: идентификатор, название, описание, **роли** (`explore`, `propose`, `coding`; нужна хотя бы одна), **теги стека**
(только из словаря организации) и прочие теги. Кнопка «Проверить» у образа ещё раз спрашивает registry и показывает
причину, если registry образа больше не подтверждает. Образ, на который ссылается профиль, удалить нельзя.

**Теги стека.** Словарь тегов (`rust`, `node`, `react` и т. п.) правится под списком образов в строке «Теги стека организации»
и общий для организации. Образу назначаются только теги из словаря. Тег, удалённый из словаря, остаётся на существующих
образах, но следующая правка такого образа будет отклонена.

**Профиль.** В форме профиля вместо поля `image_digest` — список образов организации с фильтром по тегу и по роли; ссылку
или digest вручную в профиль ввести нельзя. Профиль хранит slug выбранного образа (`image`), контроллер берёт ссылку образа из
каталога при запуске Job'а, поэтому Job идёт ровно с проверенным digest. Роль, которую runtime даёт профилю, должна входить
в роли его образа, иначе runtime или профиль отклоняются с названием роли и образа.

**Профили без образа не работают.** Профиль обязан иметь `image`. Строка `image_digest` в теле профиля при записи не принимается
ни формой, ни REST, ни импортом: запись отклоняется с сообщением «a profile needs an image: choose one from the organization's
images». Профили, созданные до появления образов (со строкой `image_digest` и без `image`), остаются в каталоге как данные, но
не запускаются: в ленте для контроллера они не готовы с причиной `no_image`, задачи на них не диспатчатся, а страница
пишет «У этого профиля нет образа, и он не запускается». Чтобы такой профиль заработал, откройте его на странице моделей,
выберите образ из списка и сохраните. Отдельной миграции нет. Импорт каталога контроллера (`scripts/import-agent-catalog.sh`,
`POST /orgs/{id}/model-catalog/import`) профили не создаёт: документ, в котором есть профиль, отклоняется целиком и ничего не пишет.
Образы и профили на них заводятся на странице моделей, остальное (провайдеры, deployments, runtimes) импорт загружает как раньше.

**Теги задачи и выбор профиля.** Стековые теги образа становятся capability профиля вида `stack:<тег>`. Задача с тегом,
который есть в словаре организации, уходит только на профиль с образом этого стека; если такого профиля нет, задача не
диспатчится и на странице задач пишет «в организации нет образа стека …: зарегистрируйте образ и профиль на нём». Тег
вне словаря выбор профиля не ограничивает. **Ловушка стенда:** пока тег задачи не внесён в словарь, задача уходит на любой
свободный профиль, в том числе в образе по умолчанию (так было на живом прогоне, см.
`openspec/changes/agent-images-and-run-journal/evidence/3.1-live-run-2026-10-08.md`).

**Registry стенда.** На стенде registry — обычный `distribution` (`k8s/dev-stack/registry.yaml`, порт 5000 на хосте).
Скрипты `demo/stand-registry.sh` (`up`, `push`, `register`, `status`) и `demo/stand-live-image-run.sh` описаны в `demo/README.md`;
адрес и список образов — в `demo/stand-registry.env`. Узлы кластера должны уметь тянуть из каждого заведённого registry.
На одноузловом стенде containerd читает `localhost:5000` по HTTP без настройки. Для registry на другом хосте или для кластера
из нескольких узлов на каждом узле нужен `hosts.toml` containerd (`config_path`), например
`/etc/containerd/certs.d/<host:port>/hosts.toml`:

```toml
server = "http://<host:port>"

[host."http://<host:port>"]
  capabilities = ["pull", "resolve"]
```

**Учётные данные registry для Job'а.** Registry с паролем работает и для запуска, не только для проверки образа (REQ-ARI-008).
Пароль задаётся один раз: секрет платформы (страница моделей, раздел секретов) со значением `user:password`, делится по **первому**
двоеточию, поэтому в пароле двоеточия допустимы; на этот секрет ссылается поле «Учётные данные» registry. Когда создаётся Job
managed-запуска, контроллер просит у платформы учётные данные registry **образа профиля этого запуска**
(`POST /repos/{id}/agent-runs/{run}/registry-pull-credential`; в запросе ничего не называется, чужой registry спросить нельзя),
делает Secret типа `kubernetes.io/dockerconfigjson` `agent-managed-pull-<run>` для хоста из ссылки образа и подключает его к Pod'у через
`imagePullSecrets`. Secret живёт столько же, сколько запуск, и удаляется вместе с остальными Secret'ами запуска. Каждая выдача пишется
в журнал аудита каталога моделей (`registry_secret_resolved`) с запуском и без значения. Выдача доступна только администратору
организации (контроллеру), только для запуска, который не завершён. У registry без учётных данных Job не меняется. Пароль не попадает
в ленту каталога, манифест Job'а и логи. Если платформа отказывает в выдаче (запуск завершён, профиль без образа, секрет не в формате
`user:password`, учётные данные хранятся вне платформы), Job не создаётся, причина видна в ошибке контроллера. Проверено на стенде:
`demo/stand-locked-registry.sh` поднимает registry с паролем на `127.0.0.1:5001`, свидетельство —
`openspec/changes/registry-pull-secret/evidence/2.1-live-run-2026-10-08.md` (при том же образе без Secret'а Pod стоит в `ImagePullBackOff`).

**Recovery (возобновление после потери контроллера).** Job возобновления идёт на образе **профиля, который закрепил прерванный запуск**:
сервер копирует `profile_id` и `profile_version` прерванного запуска в новый и возвращает их в ответе `resume`. Берётся закреплённая
версия, а не текущая и не любой готовый профиль. Контроллер просит у платформы учётные данные registry для **возобновлённого** запуска
тем же маршрутом, что и для обычного Job'а, и только после этого создаёт Secret'ы и Job: у Job'а `imagePullSecrets`, Secret
`agent-managed-pull-<run>` удаляется вместе с остальными Secret'ами запуска (и когда кластер отверг Job). Отказ платформы Job не
создаёт, и в кластере ничего не остаётся. Если закреплённый профиль не готов или его нет в каталоге контроллера, возобновление
блокируется, причина (например `image_missing`) пишется в лог контроллера, а запуск остаётся без Job'а. Запуск без профиля (созданный до
каталога образов) возобновляется, как раньше, на любом готовом профиле, и у платформы учётные данные не запрашиваются. Проверено тестами
контроллера против фейкового API Kubernetes и тестом сервера на настоящей базе; живой прогон возобновления на стенде не делался.

**Не реализовано.** Адрес службы токенов из ответа registry не берётся (так задумано). Кэш токенов живёт в памяти одного процесса и не
общий между экземплярами. Образ валидации и образ советника учётных данных registry не получают. `oauth2` и Harbor на живых службах не
проверялись.

### 13.1.4. Детальный журнал managed-запуска и история задачи

**Настройка.** На странице организации блок «Детальный журнал managed-агентов»: флажок «Писать детальный журнал» и срок
хранения (от 1 до 365 дней, по умолчанию 30). Журнал содержит полные тексты запросов к модели, ответов и вызовов
инструментов; ключи deployment и grant запуска заменяются на `***` по значению, остальные секреты — по шаблонам. Запуск
берёт настройку **в момент создания** и хранит её в поле `journal_enabled`: переключение настройки не меняет идущие
запуски. Выключение ничего не удаляет — записанное хранится до конца срока. Кнопка «Удалить журналы» (после второго
подтверждения) удаляет записи и их тела во всех запусках организации; сами запуски остаются.

**Чтение.** Журнал запуска открывается на странице «Активность агентов» в карточке запуска («Журнал запуска»):
раунды с токенами (`вход → выход`), временем и числом вызовов инструментов; запрос к модели, ответ и каждый вызов
раскрываются по клику, длинные записи усечены до 1 МиБ с пометкой исходного размера. Если журнал неполный — worker не
смог сохранить запись, — страница называет первую пропущенную запись, а сам запуск не прерывается. Тот же журнал читают
REST `GET /repos/{id}/agent-runs/{run}/journal?after_seq&limit` и MCP `get_agent_run_journal` — с правом чтения запуска.
Запуск без журнала страница помечает: «детальный журнал не писался».

**История задачи.** В строке задачи на странице «Задачи» бейдж **«История»** открывает хронологию по всем запускам задачи:
создана, ожидание (с причиной), выбор профиля, взята, запуск и завершение (с классом сбоя), повтор, эскалация, возврат,
отмена, завершение. Историю платформа пишет всегда — независимо от настройки журнала, его срока и «Удалить журналы». У события
запуска можно открыть его детальный журнал, если он есть; иначе страница пишет, что его нет. Читается постранично:
REST `GET /repos/{id}/tasks/{task}/history?after_seq&limit` и MCP `get_task_history` (право чтения задачи; тела журнала
запроса отдаёт только маршрут запуска).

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

#### Model Gateway для managed worker и проверок моделей

Model Gateway принимает вызовы управляемых worker'ов, обращается к
провайдеру с ключом из хранилища платформы и ведёт admission/ledger
согласно режиму, закреплённому за run. Он также обслуживает проверки моделей
из control plane. В репозитории есть dev-развёртывание gateway, но нет
готового production Helm chart или манифеста сервера; границы Kubernetes
развёртывания описаны в подразделе 13.2.4.

##### Запуск dev gateway и подключение controller

Из checkout репозитория выполните:

```sh
sh scripts/run-model-gateway-k8s.sh up
sh scripts/run-model-gateway-k8s.sh status
```

Команда `up` применяет dev-манифест, запускает две реплики и создаёт
необходимые Kubernetes Secrets. `model-gateway-runtime` содержит настройки
доступа gateway к PostgreSQL и Vault; `model-gateway-control-plane`
содержит общий сервисный токен для диагностических запросов control plane.
Повторный запуск сохраняет уже существующие значения. Скрипт и манифест
находятся в `scripts/run-model-gateway-k8s.sh` и
`k8s/dev-stack/model-gateway.yaml`; их параметры и dev-значения описаны
в заголовке скрипта. Не переносите dev-токены и dev-адреса в production.

Для managed worker controller должен разрешать Service gateway. Для
dev-стенда задайте переменную до запуска существующего controller launcher:

```sh
export APP_MODEL_GATEWAY_URL=http://model-gateway.platform-dev.svc.cluster.local:8081
sh scripts/run-agent-controller-k8s.sh up
```

Launcher передаёт адрес controller через его ConfigMap. Если
`APP_MODEL_GATEWAY_URL` не задан, сохраняется legacy-маршрут worker'а
напрямую к Provider, если для него настроены соответствующие credentials;
само значение `gateway_mode` не включает сетевую маршрутизацию. После
настройки URL недоступность gateway приводит к временной ошибке вызова:
worker не переключается автоматически на прямой вызов провайдера.

##### Ключи Provider и режимы Deployment

Ключ провайдера, которым будет пользоваться gateway, должен храниться в
SecretStore платформы. В **Models → Providers** откройте Provider, выберите
ввод ключа и вставьте значение в поле пароля. При сохранении сервер шифрует
секрет через настроенный SecretStore/Vault; UI и API возвращают только
ссылку на имя и версию, но не plaintext ключа. Укажите этот Provider в
Deployment. Для вызова через gateway ссылка должна иметь
`secret_ref.store=platform`; ссылка на Kubernetes или другое внешнее
хранилище gateway не читает и вызов отклонит. Чтобы перенести существующий
ключ из внешнего хранилища, введите его значение в платформенную форму
Provider, проверьте, что в настройке указано хранилище платформы, и только
после переноса всех других потребителей удаляйте старую копию. Provider без
ключа остаётся допустимым для endpoint'ов, которым ключ не нужен.

В **Models → Deployments** выберите режим gateway:

* `shadow` (режим по умолчанию): worker продолжает делать admission и
  сообщать usage; gateway пропускает поток, сохраняет наблюдение и сверяет
  числа с ledger worker'а. Gateway не создаёт второй ledger расхода.
* `enforce`: gateway делает admission, резервирует и учитывает расход;
  worker не дублирует admission и отчёт.

Режим записывается в run при его создании. Изменение Deployment действует
на новые run и не меняет уже созданные. В shadow-режиме сверку можно
посмотреть командой `sh scripts/run-model-gateway-k8s.sh report [RUN_ID]`;
она показывает сравнение gateway и worker и число ledger-записей для run.

##### Проверки моделей на сервере

Проверки и диагностика из control plane используют тот же gateway URL и
общий Secret `model-gateway-control-plane`. Токен gateway не является
ключом Provider и не передаётся worker'у: запросы managed worker
аутентифицируются отдельным run grant. В этом dev-стенде сервер запускается
локальным бинарём: `run-platform.sh` вызывает `demo/run-demo.sh`, тот
запускает сервер через `scripts/with-model-gateway.sh`. Когда задан
`APP_MODEL_GATEWAY_URL`, launcher передаёт серверу URL и
`APP_GATEWAY_SERVICE_TOKEN`. Если токен явно не задан, launcher читает его
из ключа `token` Secret `model-gateway-control-plane`, созданного командой
`sh scripts/run-model-gateway-k8s.sh up`. Используются
`MODEL_GATEWAY_NAMESPACE` (по умолчанию `platform-dev`) и
`KUBE_CONTEXT` (по умолчанию текущий контекст). Недоступный, пустой или
повреждённый Secret останавливает дочерний процесс; токен в вывод не
печатается.

Service gateway — ClusterIP, поэтому адрес с DNS кластера доступен серверу
только из подходящей сетевой среды. Для локального бинаря можно держать
port-forward в отдельном терминале:

```sh
kubectl -n platform-dev port-forward service/model-gateway 18081:8081
```

При следующем запуске платформы укажите доступный локальному серверу адрес:

```sh
APP_RUNTIME_DIR=/home/tolik/enterprise-git-platform-runtime \
APP_MODEL_GATEWAY_URL=http://127.0.0.1:18081 sh ./run-platform.sh up
```

При запуске бинаря напрямую используйте тот же launcher:
`APP_MODEL_GATEWAY_URL=http://127.0.0.1:18081 sh scripts/with-model-gateway.sh /path/to/server`.
Для runtime-копии сначала обновите скрипты из слитого изменения. Уже
работающий сервер окружение не перечитывает, его перезапуск выполняет
оператор. После `ROTATE_SERVICE_TOKEN=1 sh scripts/run-model-gateway-k8s.sh up`
нужен новый запуск сервера, чтобы он прочитал новый токен; явно экспортированный
старый токен нужно обновить или убрать. Если server-to-gateway URL не задан,
проверки модели идут по прежнему пути.

##### Неаутентифицированные health endpoints

`GET /healthz` и `GET /readyz` не требуют аутентификации и возвращают
только HTTP-статус без тела с внутренними подробностями. `/healthz`
проверяет только живость процесса; `/readyz` выполняет `SELECT 1` в
PostgreSQL с коротким таймаутом и отвечает `503`, если БД недоступна.
Не публикуйте ClusterIP gateway через публичный Ingress/LoadBalancer без
отдельного сетевого ограничения. Доступность health endpoints ограничивается
сетевым периметром, а не токеном gateway. NetworkPolicy ограничивает трафик
только если это обеспечивает CNI-кластер; на dev-стенде с Flannel
применённая NetworkPolicy не фильтрует пакеты, поэтому здесь она не является
границей безопасности. Основной model endpoint требует run grant, а
диагностические endpoints — сервисный токен control plane.

Затем запустите dev web-клиент из каталога `web/` (для HTTPS backend):

```sh
VITE_DEV_HTTPS=true npm run dev -- --host 127.0.0.1
```

Путь runtime в примере — значение именно этого стенда, замените его на свой.
Перед запуском сервера проверьте в `kubectl get pvc` и `kubectl get pods`, что
PostgreSQL, Keycloak, Redpanda, MinIO, Vault (том `vault-data`, см. «Vault
(KMS для `SecretStore`)») и Ollama используют сохранённые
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
конфигурации веб-образа (`API_BASE_URL`/`AUTH_BASE_URL`/
`SSH_CLONE_HOST`, читаются при **старте контейнера**,
не запечены в сборку) и объяснение `network_mode: host` — `DEMO.md`.

**Чего в demo-бандле нет.** `validate_proposed_change` (раздел 11.6) без
реального Kubernetes-кластера сообщает ошибку конфигурации при вызове —
бандл его не поднимает; всё остальное работает как обычно.
Multi-node/гео-репликация тоже не поднимаются — бандл всегда один
инстанс `server`.

### 13.2.3. Публикация образов

Скрипт `build_and_push.sh` в корне репозитория собирает и публикует шесть
образов в **один** Docker Hub репозиторий (`docker.io/anatolse/entegit`,
переопределяется `IMAGE_REPOSITORY`). Образы различаются тегом:

| Тег | Образ |
|-----|-------|
| `:server` | сервер (`--target runtime`) |
| `:web` | веб-интерфейс (`web/Dockerfile`) |
| `:server-intelligence` | сервер со встроенной embedding-моделью (`--target runtime-intelligence`, необязательный вариант, см. DEMO.md) |
| `:agent-controller` | контроллер managed-пула (`--target runtime-controller`) |
| `:model-gateway` | model gateway (`--target runtime-model-gateway`) |
| `:managed-agent-worker` | эфемерный worker Job (`--target runtime-managed-agent-worker`) |

Все образы собираются до первой публикации: если одна сборка падает, в
реестр ничего не уходит. Движок контейнеров задаётся `CONTAINER_ENGINE`
(по умолчанию `podman`). `docker-compose.demo.yml` собирает только `server`
и `web` и ничего не публикует.

```sh
podman login docker.io
./build_and_push.sh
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
На локальном Fedora host-level стенде потребовалось пересобрать Kata guest
initrd. Уменьшенный Fedora initrd не содержал `root` в `/etc/passwd`, хотя
содержал пользователя `dbus`; из-за этого гостевой `dbus-daemon` завершался с
`Unknown username "root"`, а CRI показывал `Connection reset by peer`.
Установка `dbus.service` устранила только первый слой: `Type=dbus` оставлял
сервис в `activating`, и PID 1 не публиковал `org.freedesktop.systemd1`.
Рабочая комбинация — запись `root` и `dbus` в guest passwd, system-bus unit с
`Type=exec`, готовый `dbus.socket` и штатная socket activation. Это относится
к Fedora Kata initrd, не к D-Bus хоста.

Отдельный сетевой дефект: `virtio_net.ko` присутствовал в initrd, но не
загружался сам. До загрузки модуля guest имел только `lo`, и RPC Kata agent
`UpdateInterface` не завершался. Drop-in для `kata-agent.service` запускает
`modprobe virtio_net` до агента. Исходники исправления и ограничения целевой
платформы описаны в [`k8s/kata/dbus-initrd/README.md`](../../../k8s/kata/dbus-initrd/README.md).

На этом хосте установка/пересборка выполняется явно, с правами root и
предварительной резервной копией текущего initrd:

```bash
sudo bash scripts/rebuild-local-kata-initrd-with-dbus.sh
bash scripts/test-local-kata-runtime.sh platform-dev
```

Первый скрипт предназначен только для Fedora с установленным Kata osbuilder;
он проверяет новый образ на наличие service, ordering drop-in, `virtio_net`,
`root` и `dbus`, а при неудачной проверке восстанавливает сохранённый initrd.
Второй создаёт временный ограниченный Pod с `runtimeClassName: kata-qemu` и
проверяет именно живой путь Kubernetes → CRI → QEMU → guest: Pod `Ready`,
гостевое ядро, `eth0` и совпадение адреса интерфейса с Pod IP; затем удаляет
только созданный probe Pod. Не удаляйте backup initrd, пока smoke-test не
успешен.

Успех этого smoke-test доказывает boot и сеть Kata Pod на этой конфигурации,
но не автоматически доказывает успешный `validate_proposed_change` до checkout
и выполнения команды. Полный validation Job имеет свой init/checkout, сетевой
доступ к Git endpoint, образ, PAT и команду; при сбое проверьте `describe pod`,
логи init- и основного контейнеров и фактический Job spec. Не приписывайте
ошибку checkout гостевому boot, если probe Pod уже подтвердил `Ready` и `eth0`;
и наоборот, не считайте запуск QEMU достаточным доказательством готовности
validation pipeline. Диагностика RuntimeClass и Job — в `k8s/README.md`.

Измерения одной локальной машины после выхода Pod на steady state: Kata
guest стартовал примерно за 5–6 секунд, обычный runc Pod — около 1 секунды.
Измеренный PSS QEMU + shim составил около 421 МиБ против около 11 МиБ у runc
shim + процесса; добавочная стоимость этой конфигурации — примерно 410 МиБ
PSS на Pod. Это единичный стендовый замер, а не гарантия для другого ядра,
версии Kata или нагрузки. `kubectl top` в этом кластере не был доступен без
Metrics API; PSS снимался на узле из `/proc`, после прогрева. Планируйте
ресурсы по собственным измерениям.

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
