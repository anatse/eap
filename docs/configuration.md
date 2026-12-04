# Настройки лимитов

Все эксплуатационные лимиты задаются конфигурацией стенда, а не константами
в коде. Значения по умолчанию сохраняют прежнее поведение; диапазоны проверяет
`AppConfig::validate` (сервер) или разбор `AGENT_WORKER_*` (worker). Неверное
значение останавливает запуск, а не подменяется молча.

## Checkpoint и continuation (сервер)

Переменные окружения сервера (`APP_*`, ConfigMap/`.env`). Читаются один раз при
старте; применяются к новым checkpoint и resume.

| Переменная | По умолчанию | Допустимо | Что делает |
|---|---:|---|---|
| `APP_CHECKPOINT_MAX_ARTIFACTS` | 256 | 1..=4096 | Артефактов в одном checkpoint. |
| `APP_CHECKPOINT_MAX_ARTIFACT_BYTES` | 8388608 (8 MiB) | 1 B..=512 MiB | Размер одного артефакта. |
| `APP_CHECKPOINT_MAX_TOTAL_BYTES` | 67108864 (64 MiB) | 1 B..=4 GiB, не меньше лимита артефакта | Суммарный размер артефактов checkpoint. |
| `APP_CHECKPOINT_DOWNLOAD_URL_TTL_SECONDS` | 900 (15 мин) | 60..=86400 | Время жизни presigned-ссылки на артефакт. |
| `APP_CHECKPOINT_RETENTION_DAYS` | 30 | 1..=3650 | Сколько дней checkpoint доступен для recovery. |
| `APP_CONTINUATION_PACK_MAX_BYTES` | 32768 (32 KiB) | 1 B..=4 MiB | Верхняя граница continuation context pack. |
| `APP_MR_DIFF_MAX_CONTENT_BYTES` | 4194304 (4 MiB) | 1 B..=256 MiB | Сколько содержимого блобов читает одна страница diff MR для hunks; список путей не режется. |

Фактические значения пишутся в лог сервера строкой `effective checkpoint limits`.

## Worker harness (контроллер → Job)

Контроллер пробрасывает переменные `AGENT_WORKER_*` из своего окружения в
каждый worker Job. Меняются в ConfigMap контроллера, без пересборки образа.
Worker читает их при старте; `0` запрещён.

| Переменная | По умолчанию | Что делает |
|---|---:|---|
| `AGENT_WORKER_MAX_TOOL_OUTPUT_BYTES` | 65536 (64 KiB) | Сколько байт результата одного tool остаётся в контексте. |
| `AGENT_WORKER_MAX_FAILURE_EVIDENCE_BYTES` | 4000 | Сколько байт вывода упавшей проверки цитируется в ошибке попытки. |
| `AGENT_WORKER_MAX_PROCESS_STATE_BYTES` | 65536 (64 KiB) | Размер resumable process state в checkpoint. |
| `AGENT_WORKER_MAX_MODEL_ROUNDS_CAP` | 128 | Жёсткий потолок раундов модели поверх профильного `max_model_rounds`. Ужесточает профильный лимит; выше 128 не поднимает — 128 остаётся схемным пределом каталога профилей. |
| `AGENT_WORKER_MAX_RESET_WAIT_SECONDS` | 604800 (7 дней) | Максимальное ожидание сброса лимита провайдера. |
| `AGENT_WORKER_INPUT_KEPT_RECENT_ROUNDS` | 4 | Сколько последних раундов диалога всегда сохраняет input bound. |
| `AGENT_WORKER_SEARCH_PATTERN_MAX_CHARS` | 200 | Максимальная длина шаблона `search_code`. |
| `AGENT_WORKER_SEARCH_LINES_PER_FILE` | 4 | Совпадающих строк на файл в `search_code`. |
| `AGENT_WORKER_SEARCH_MAX_MATCHES` | 40 | Всего совпадений в ответе `search_code`. |
| `AGENT_WORKER_SEARCH_LINE_MAX_CHARS` | 200 | Символов одной совпавшей строки. |
| `AGENT_WORKER_RELAYED_STRING_CHARS` | 600 | Максимальная строка в relayed-событии harness. |
| `AGENT_WORKER_READ_WHOLE_FILE_BYTES` | 24576 (24 KiB) | До этого размера файл читается целиком, больше — постранично. |
| `AGENT_WORKER_READ_RANGE_MAX_LINES` | 400 | Строк за одно постраничное чтение. |
| `AGENT_WORKER_WRITE_TEST_ROUND_NOTICES` | `8,4,2` | Раунды, на которых стадия `write_test` предупреждает модель. |

## Контроллер

| Переменная | По умолчанию | Что делает |
|---|---:|---|
| `APP_WORKER_DEFAULT_MAX_MODEL_ROUNDS` | 32 | Fallback для старого профиля без явного `max_model_rounds`. Новые профили обязаны задавать значение сами. |
| `APP_WORKER_DEFAULT_MAX_TOOL_CALLS` | 256 | То же для `max_tool_calls`. |

## Run-level лимиты (профиль/каталог)

Эти значения не env, а поля профиля в model catalog; меняются версией профиля
без пересборки:

- `max_model_rounds`, `max_tool_calls` — бюджет попытки;
- `deadline_seconds`, `idle_seconds`, `hard_ceiling_seconds` — время жизни Job;
- `max_attempts`, `escalation_depth` — цепочка попыток;
- `cpu_limit`, `memory_limit`, `isolation`, `image` — ресурсы и образ;
- `advisor_consultations_per_attempt`, `provider_retry_delay_seconds`,
  `max_model_limit_wait_seconds` — поведение при лимитах провайдера.

Runtime и assignment хранят `profile_version`, поэтому после выпуска новой
версии профиля их нужно перевести на неё; это делает
`scripts/publish-managed-worker-image.sh`.

## Что остаётся константой

Не являются настройками и не выносятся: версии форматов (`schema_version`),
имена событий и полей протокола, тексты промптов, перечисления стадий и
тестовые фикстуры. Это контракт, а не эксплуатационный лимит.
