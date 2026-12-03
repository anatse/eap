# Gate B0 — подготовка доверенной проверки

Дата: 2026-12-03. Владелец принял B0.1/B0.2 и вариант №1 по allowlist (точечное добавление
доверенного образа). Gate B1/B2 **NOT RUN**. Ожидается Owner Runtime Restart.

## Owner Gate B0 решение

- B0.1 и B0.2 приняты с ограничениями независимого тестирования.
- По allowlist принят вариант №1: добавить только `showcase-validator`, pinned by digest; не
  удалять существующие образы, не использовать wildcard, не отключать проверку.
- Разрешено подготовить изменение конфигурации и инструкции; shared runtime не перезапускать.
- Gate B1/Gate C не начинать; PR #8 оставить Draft.

## B0.1 Документы и публичность

- `docs/agent-showcase-runbook.md`: статус «Gate A ACCEPTED; Gate B0 остановлен на allowlist; Gate C NOT RUN».
- Решение владельца зафиксировано в `owner-gate-a-decision.md` и в этом файле.
- Evidence-пакет очищен от имён хостов, namespace, container runtime и локальных путей; остались
  SHA, run/MR/check/task ID, digest образа и публичные пути.

## B0.2 Оракул

Оракул расширен в рамках REQ-AUTH-001: истёкшая и давно истёкшая сессии отклоняются, текущая и
далёкая будущая принимаются. Равенство времени не проверяется: требование его не задаёт.

Кандидат компилируется как библиотека **без** `cfg(test)`; тест линкуется через `--extern`.
Успех требует полного `test result: ok. 4 passed; 0 failed`, поэтому `std::process::exit(0)` до
завершения тестов не принимается за успех. Набор конечен и не доказывает корректность
произвольного кандидата на всех входах и не гарантирует защиту от произвольной намеренной подделки.

## B0.3 Validation image и allowlist

Образ собран на `rust:1.98.1-slim-trixie`; оракул и runner внутри, кандидат компилируется
отдельно.

**Registry-qualified reference:** `localhost:5000/eap/showcase-validator@sha256:b07d31a0b55ed55a2e3fe57995a0d81ab1d954edf463ef73eb9fe2f0bac1085c`.

Важно: локальный image ID `sha256:945b…` **не** является digest манифеста. Digest проверен в
registry (`skopeo inspect`, `Digest=sha256:b07d31…`) и Kubernetes Job, который стартовал по
digest и прошёл 4/4. Именно `b07d31…` добавлен в allowlist.

Проверки образа:

| Случай | Результат |
|---|---|
| некорректный baseline | RED (2 passed, 2 failed) |
| корректный положительный контроль | GREEN (4 passed) |
| подмена через `cfg(test)` | RED |
| некорректный кандидат с grep-комментариями | RED |
| преждевременный exit 0 | не принят: нет полного `4 passed` |

### Изменение конфигурации

Источник allowlist — `redeploy_env server` в `$APP_RUNTIME_DIR/redeploy.conf`; значение
переопределяет `DEFAULT_ALLOWLIST` из `run-platform.sh`. Исходное действующее значение (из
процесса сервера):

```
docker.io/alpine/git:latest,docker.io/library/rust:1.98.1-slim-trixie,docker.io/library/node:22-bookworm-slim,localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache
```

Точный diff `redeploy.conf` (существующие четыре образа сохранены, добавлен один pinned):

```diff
         server)
             export APP_VALIDATION_POSTGRES_VECTOR_IMAGE
             APP_VALIDATION_POSTGRES_VECTOR_IMAGE=docker.io/pgvector/pgvector@sha256:cf134a767f474095eeba57e0117be8e568e011a63f33fbf252f14c9b760f8e6f
+            # Gate B0 (owner-approved 2026-12-03): add the trusted showcase validator, pinned by registry manifest digest.
+            export APP_VALIDATION_IMAGE_ALLOWLIST
+            APP_VALIDATION_IMAGE_ALLOWLIST="docker.io/alpine/git:latest,docker.io/library/rust:1.98.1-slim-trixie,docker.io/library/node:22-bookworm-slim,localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache,localhost:5000/eap/showcase-validator@sha256:b07d31a0b55ed55a2e3fe57995a0d81ab1d954edf463ef73eb9fe2f0bac1085c"
             export APP_JENKINS_BASE_URL=http://127.0.0.1:8090
```

Изменение записано в `redeploy.conf`; **работающий сервер ещё использует старое значение**.
Резервная копия: `redeploy.conf.bak-before-showcase-allowlist-20261203`. Откат — восстановить
файл и выполнить тот же перезапуск.

### Перезапуск (ожидает владельца)

- сервис: host-процесс `server` (не controller, не gateway, не web);
- активные процессы до перезапуска: 1 validation execution `83a94b3d-7347-44c4-82b5-73b6ab813df9`
  на SHA `4218d5f…` (`ai-review-pipeline`), 61 running agent run, 15 waiting_human, 2
  waiting_feedback, 1 waiting_external, 62 created;
- команда: `cd /home/tolik/enterprise-git-platform-runtime/enterprise-git-platform && scripts/redeploy.sh up server --no-pull`;
- проверка после: `server.pid` жив, `https://127.0.0.1:8080` отвечает, MCP-инструменты работают,
  в `/proc/<pid>/environ` allowlist содержит `showcase-validator@sha256:b07d31…`, неразрешённый
  образ по-прежнему отклоняется.

## B0.4 Изоляция демо-репозитория

Репозиторий `unclaimed/showcase-session-auth` (`d3b25498-a149-4f0c-a2bb-812f52cc2573`),
baseline main `dae69aa…`. Настроено:

- protected `main`, required check `agent/validate`, запрет direct/force push (правило `2644f7e0…`);
- `.platform/verify.yaml` target-ветки указывает на `showcase-validator@sha256:b07d31…`;
- allow-assignment профиля `openai-compatible-coding-worker` v70;
- отрицательный MR `1f05a475-6a27-4fcd-b60e-7574881cdd3d`, кандидат `7fe6487…`.

До перезапуска check `agent/validate` (`8fee30ef…`) падал с «image is not on the configured
validation image allowlist», не по поведению. После перезапуска требуется повторный прогон и
поведенческий RED.

## B0.5 Managed execution — причина

Задача `9bad19d4-7d5e-4f27-ba9b-0331718e1e1a` с тегом `coding` создана, но controller её не взял.
Причина установлена: controller работает как **single-repository worker** —
`APP_WORKER_REPOSITORY_URL=https://…/unclaimed/enterprise-git-platform.git`, `APP_WORKER_BASE_REF=master`
в `agent-controller-config`. Его задача и checkout привязаны к общему рабочему репозиторию, а не к
изолированному демо-репозиторию; задача демо-репозитория не может быть корректно выполнена этим
worker'ом. Менять `APP_WORKER_REPOSITORY_URL`/controller config и перезапускать controller без
отдельного решения владельца нельзя — это общая конфигурация shared runtime.

Диагностический запуск на нейтральной задаче **не выполнялся**: он либо взял бы задачу не из того
репозитория, либо потребовал бы изменения shared controller. Статус: **BLOCKED** с точной причиной.

## STOP

**STOP: Owner Runtime Restart.** После подтверждения перезапуска — проверить платформу/MCP,
применение allowlist, отказ неразрешённого образа и поведенческий RED MR `1f05a475`; затем
обновить таблицу B0 и вынести GO/NO GO для B1.
