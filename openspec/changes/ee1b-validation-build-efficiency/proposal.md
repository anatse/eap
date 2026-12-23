# Proposal: EE-1B Validation Build Efficiency

## Why

Основная validation платформы занимает 35–44 минуты (measured baseline:
`acb28251` 44.1, `ff40b59b` 43.3, `87df1fd7` 37.4, `2fce8ae8` 35.8 минут).
Разбор durable-логов показывает, что доминирующая потеря — **повторная холодная
компиляция**: за один suite суммарно 1561 инвокаций `Compiling` на 56 задач-Jobов,
каждая начинает с пустым target-каталогом; одиночный acceptance Job тратит
7m05s на компиляцию 771 крейтов против 0.64s исполнения теста. Это главный
ограничитель скорости разработки.

## What Changes

- Горячий target-кэш для validation Jobs (content-addressed по Cargo.lock +
  toolchain + build profile, обновление только из trusted executions).
- Сужение команды acceptance-фильтра до пакета задачи (`-p`) вместо всего workspace.
- Единая фаза сборки test-бинарей (`--no-run` один раз) с исполнением задач по
  готовым бинарям и ограниченным параллелизмом независимых задач.
- Опционально: sccache с доверенным бэкендом.

## Capabilities

### Modified: unified-verification-evidence

- Скорость физического исполнения validation не меняет семантику evidence:
  reuse-планировщик EE-1, exact-SHA привязка, completeness/fail-closed и
  human-only gates сохраняются без изменений. Недоверенный кэш не может стать
  источником доверенных результатов: cargo перепроверяет fingerprints, результаты
  проверок всегда вычисляются заново.

## Impact

- Code: `apps/server` (validation executor, job preparation), `.platform/tasks.yaml`
  (filter command), k8s dev-stack (PVC/restore).
- Инфраструктура: общий volume/снапшот target-кэша, разрешение на запись только
  от trusted executions платформы.
- Не затрагивает: EE-1 reuse-семантику, merge gate обязательства, изоляцию org/repo.

## Goals (feasibility targets, не обещания)

- Небольшой MR: validation-путь до 5–10 минут.
- Полный прогон с горячим кэшем: до 15 минут.
- Ноль повторных совместимых компиляций внутри одного validation graph.
