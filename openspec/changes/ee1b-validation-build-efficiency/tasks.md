# Задачи — EE-1B Validation Build Efficiency

Основание: docs/ee/ee1b-validation-time-baseline.md (measured baseline из stored
executions). Модель: Sonnet. Красный тест обязателен для кодовых задач.

## 1. Quick wins

- [ ] 1.1 Горячий target-кэш validation Jobs: content-addressed volume/снапшот (ключ: Cargo.lock + toolchain + build profile), restore перед сборкой и save после успешной trusted задачи; запись кэша только из executions платформы; недоверенный кэш не создаёт доверенных результатов (Sonnet; без зависимостей; доказательство: red→green —Job с прогретым кэшем не выполняет `Compiling` для неизменённых крейтов, изменённый крейт пересобирается, подмена кэша чужим SHA не переиспользуется; ловушка: ключ кэша без build profile смешивает gnu/musl артефакты)
- [ ] 1.2 Сужение acceptance-фильтра до пакета: `rust-workspace.filter.argv` использует `-p <package>` по маппингу test identity→package вместо `--workspace` (Sonnet; зависит от 1.1 частично — измеримо и без него; доказательство: red→green на entry point — точный тест исполняется, компилируется локальный closure; ловушка: интеграционные тесты другого пакета без маппинга)
- [ ] 1.3 Замер эффекта 1.1–1.2: wall suite и acceptance Job до/после на одном MR, число `Compiling` (Sonnet; зависит от 1.1, 1.2; доказательство: измеренные числа в docs/ee/; ловушка: сравнение на разных SHA)

## 2. Engineering improvements

- [ ] 2.1 Единая фаза сборки test-бинарей: executor строит `--no-run` один раз и исполняет задачи по готовым бинарям (Sonnet; зависит от 1.1; доказательство: red→green — результат задачи идентичен до/после, fail-closed при отсутствии бинаря; ловушка: изменение набора бинарей между задачами)
- [ ] 2.2 Ограниченный параллелизм независимых задач (2–4) с общей изоляцией services и БД (Sonnet; зависит от 2.1; доказательство: red→green — конкурентные задачи не мешают, wall ≤ критическому пути + допуск; ловушка: flock на общий target без кэша 1.1)

Открытые развилки для Owner: paths-based выбор затронутых компонентов (ослабляет полноту — вне объёма без явного решения), закрытие дефектов агрегаторов Merge Gate остаётся в ee1-unified-verification-evidence 3.2.
