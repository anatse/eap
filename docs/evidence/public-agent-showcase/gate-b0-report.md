# Gate B0 — подготовка доверенной проверки

Дата: 2026-12-03. Gate B1/B2 **NOT RUN**. Остановка на существенном блокере B0.

## B0.1 Документы и публичность

- `docs/agent-showcase-runbook.md`: статус обновлён на «Gate A ACCEPTED 2026-12-03; Gate B выполняется; Gate C NOT RUN».
- Решение владельца зафиксировано в `owner-gate-a-decision.md`.
- Evidence-пакет очищен от имён хостов, namespace, container runtime и локальных путей; остались
  только SHA, run/MR/check/task ID, digest образа и публичные пути репозитория.

## B0.2 Оракул

Оракул расширен в рамках REQ-AUTH-001: истёкшая и давно истёкшая сессии отклоняются, текущая и
далёкая будущая принимаются. Равенство времени не проверяется: требование его не задаёт.

Кандидат компилируется как библиотека **без** `cfg(test)`; тест линкуется через `--extern`.
Успех требует полного `test result: ok. 4 passed; 0 failed`, поэтому `std::process::exit(0)` до
завершения тестов не принимается за успех. Набор конечен и не доказывает корректность
произвольного кандидата на всех входах.

## B0.3 Validation image

Собран `showcase-validator` на `rust:1.98.1-slim-trixie`; оракул и runner внутри, кандидат
компилируется отдельно. Digest: `sha256:945b405740ed0e6fbf46bcb765f5c1c163c911dc30b540351f68eb54631d43d2`.

Проверено локально и Kubernetes Job:

| Случай | Результат |
|---|---|
| некорректный baseline | RED (2 passed, 2 failed) |
| корректный положительный контроль | GREEN (4 passed) |
| подмена через `cfg(test)` | RED |
| некорректный кандидат с grep-комментариями | RED |
| преждевременный exit 0 | не принят: нет полного `4 passed` |

**Блокер.** Настроенный `APP_VALIDATION_IMAGE_ALLOWLIST` не содержит `showcase-validator`.
Проверка через платформу падает до запуска Job:

> `image "…showcase-validator@sha256:945b…" is not on the configured validation image allowlist`

Check Run: `8fee30ef-f283-46ea-a12d-72f6153614ba`, context `agent/validate`, conclusion `failure`.
Это не поведенческий RED: образ не был запущен. Менять глобальный allowlist и перезапускать
shared runtime без решения владельца нельзя.

## B0.4 Изоляция демо-репозитория

Создан отдельный репозиторий `unclaimed/showcase-session-auth`
(`d3b25498-a149-4f0c-a2bb-812f52cc2573`) из фикстуры. Baseline main: `c255d697…`.
Настроено:

- protected `main`, required check `agent/validate`, запрет direct/force push (правило `9e1e4000…`);
- `.platform/verify.yaml` в target-ветке указывает на `showcase-validator` по digest;
- allow-assignment профиля `openai-compatible-coding-worker` v70 на демо-репозиторий;
- отрицательный MR `1f05a475-6a27-4fcd-b60e-7574881cdd3d`, кандидат `7fe6487…`.

Проверка гейта: merge gate блокирует MR, но по причине allowlist из B0.3, не по поведению.
Агент не может изменить required check или `verify.yaml` target-ветки; image pinned по digest.
Поведенческий RED внутри платформы остаётся **BLOCKED** до решения по allowlist.

## B0.5 Managed-путь

Создана задача `9bad19d4-7d5e-4f27-ba9b-0331718e1e1a` с тегом `coding` для демо-репозитория,
assign-профиль выдан. За время наблюдения задача не была взята controller'ом; run не появился.
Задача отменена, чтобы не запуститься позже. Статус: **BLOCKED** (нет подтверждённого managed
coding run в новом репозитории; ёмкость/фид требуют отдельной проверки).

## Что требуется от владельца

Блокер B0.3 — глобальная конфигурация. Два варианта:

1. **Разрешить добавить digest `showcase-validator` в `APP_VALIDATION_IMAGE_ALLOWLIST`** и
   перезапустить shared runtime. Это меняет общую конфигурацию и требует отдельного решения.
2. **Разрешить альтернативу без глобального изменения:** использовать уже allowlisted
   `docker.io/library/rust:1.98.1-slim-trixie`, положить оракул в demo-репозиторий и закрепить его
   SHA-256 в `verify.yaml` target-ветки. Команда проверяет hash оракула до компиляции; агент не
   может изменить ни `verify.yaml`, ни принятый hash. Это отступает от буквы «оракул внутри
   образа», но сохраняет доверие и не требует restart.

Managed-путь (B0.5) нужно проверить после решения по B0.3 либо отдельным решением владельца.

## STOP

**STOP: существенный блокер Gate B0.** B1 не начинать до решения владельца.
