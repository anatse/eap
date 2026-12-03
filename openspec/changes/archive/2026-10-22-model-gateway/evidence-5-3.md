# Срез 5.3: образ, пробы и манифест gateway

Дата: 2026-10-16. База: `ba065f48bac4fe2ba4467240fdabb16320d7e48a`.
Задача остаётся незавершённой до пользовательского прогона на стенде.

## Реализация

- Dockerfile: независимая сборка `model-gateway-builder`, scratch runtime
  `runtime-model-gateway` с бинарём, его динамическими библиотеками и CA;
  пользователь 65532. В `build_and_push.sh` добавлен образ `model-gateway`.
- В production gateway изменены только маршруты и обработчики проб:
  `/readyz` выполняет `SELECT 1`, включая получение соединения в таймаут 1 с;
  `/healthz` возвращает 200 без зависимости от БД. Без аутентификации,
  ответы пустые, ошибка readiness — 503.
- `k8s/dev-stack/model-gateway.yaml`: две реплики, ClusterIP 8081,
  ServiceAccount без RBAC и без токена, ConfigMap, ссылки на Secret,
  ресурсы и обе HTTP-пробы. NetworkPolicy относится к 4.6.
- Подготовка Secret и подключение серверного процесса описаны в
  `k8s/dev-stack/model-gateway.md`. Манифеста сервера в `k8s/` нет;
  `docker-compose.demo.yml` содержит сервер вне Kubernetes. Общий источник
  служебного токена — `model-gateway-control-plane/token`; запуск внешнего
  сервера должен получить значение оттуда. Доступный ему URL задаётся при
  запуске. Новый манифест сервера не создавался.

## Доказательство на настоящих артефактах

`apps/model-gateway/tests/gateway.rs` использует существующие хелперы
провайдера, run, deployment и квоты. Два настоящих `model_gateway::router`
слушают разные порты, отдельные пулы смотрят в одну настоящую PostgreSQL.
Один run вызывает обе реплики: повтор ключа на второй получает 409
`request_key_already_admitted`; другой ключ при квоте в полтора резерва
получает 429, до провайдера доходит ровно один запрос. Вторая реплика видит
резерв первой; после usage первой она принимает следующий запрос, а учёт
второго виден первой (40 input, 7 output, резерв 0).

Тест проб вызывает HTTP без аутентификации: настоящая БД даёт readiness 200,
`connect_lazy` к `127.0.0.1:1` с acquire timeout 30 с даёт readiness 503
в пределах клиентского таймаута 3 с. Liveness в обоих случаях 200;
тела ответов пустые.

### Наблюдавшееся красное

Мутировался production-код, тесты не менялись:

| Мутация | Наблюдение |
| --- | --- |
| readiness всегда 200 | ожидалось 503, получено 200 |
| readiness проверяет только `pool.is_closed()`, без SQL | ожидалось 503, получено 200 |
| healthz вызывает readiness | ожидалось 200, получено 503 |
| повтор admission пропускается к провайдеру | ожидалось 409, получено 200 |
| admission подменяет лимит квоты на `i64::MAX` | ожидалось 429, получено 200 |
| settlement потока отключён | `replica-1 was never settled in the ledger` |

Все шесть прогонов завершились `test result: FAILED`, exit 101. Скрипты
запускались detached; каждый cargo-процесс — в отдельной группе, таймаут
300 с с `killpg(SIGKILL)`. До мутаций сохранены бэкапы, после каждой серии
production-файлы восстановлены, `cmp` успешен; затем выполнен `touch`
исходников для пересборки после мутантов.

### Проверки

- `cargo test -p model-gateway --test gateway -- --nocapture`:
  31 passed, 0 failed; повторён после восстановления мутаций.
- `kubectl apply --dry-run=client -f k8s/dev-stack/model-gateway.yaml`:
  ServiceAccount, ConfigMap, Deployment и Service — успешно, с проверкой
  схемы локального API. Реального применения не было.
- `cargo clippy -p model-gateway --all-targets -- -D warnings`: exit 0,
  без предупреждений.
- `cargo run -p xtask -- lint-deps`: exit 0,
  `OK — no forbidden crate-dependency edges found`.
- `bash -n build_and_push.sh`, `git diff --check`: успешно.

### Известные предупреждения вне среза

`cargo check --workspace --all-targets` завершился с exit 0, но сообщает два
`dead_code`:
`apps/agent-controller/src/worker.rs:1172`, метод
`OpenAiCompatibleAdapter::stream_chat_with_output_cap` не используется в
`agent-worker`. Файл побайтно совпадает с базой master (blob
`b960661dfbd65a5e4c9b5809fb67e2060e4a19bf`) и запрещён к изменению условиями
задачи. Второе предупреждение —
`apps/server/src/managed_job_intents.rs:993`, неиспользуемая функция
`reserve_retry_paused`. Этот файл также совпадает с базой (blob
`9b757915bbeb3a63de790c6800d4e0546c0a2a74`); в срезе не менялся.
Поэтому workspace нельзя предъявлять как проверенный без предупреждений;
gateway clippy при этом чист.

## Границы доказательства

Не проверены: сборка и запуск контейнерного образа, публикация образа,
применение манифеста и две реплики в кластере, доступ pod → host БД/Vault,
подключение внешнего сервера к ClusterIP и передача ему общего Secret,
TLS между сервером и gateway, потеря реплики посреди стрима. Прогон двух
HTTP-серверов над общей БД не заменяет эти проверки. Общий runtime не
перезапускался. Применение и живой прогон выполняет пользователь.
