# ADR-V2-017: Встроенный pipeline engine убирается из целевой архитектуры

**Статус:** предложение на ревью (AV2-D1…D12 прямо о нём не говорят; решение вытекает из
выбора Execution Fabric и внешнего CI/CD).
**Фаза:** Ф0 (решение), правка `ARCHITECTURE.md` — задача 3.2. **Связано:** `design.md` разделы
13, 22; `ARCHITECTURE.md` §3.3, §4.2a, §7, §8.

## Контекст

- `ARCHITECTURE.md` хранит «готовый, но отложенный» дизайн: Pipeline Engine (DSL,
  DAG-планировщик) и CI Controller на Kubernetes Job'ах — раздел §3.3, фаза 6, crate'ы
  `ci/` и `runner/`, приложение `ci-controller/` (§7, §8).
- В коде этих crate'ов нет (`crates/`: `adapter-contracts`, `agent-controller`, `agentgw`,
  `architecture`, `auth`, `common`, `git`, `intelligence`, `metadata`, `plugin`, `search`,
  `secrets`, `spec`, `storage`, `test-support`; `apps/`: `agent-controller`, `server`,
  `xtask`) [код].
- Роль «выполнить контейнер до завершения» уже закрыта другими механизмами:
  - `agent-controller` создаёт k8s Job'ы для агентских попыток (`kube`);
  - validation runtime (`durable-validation-runtime`) исполняет проверки на точном SHA;
  - `.platform/tasks.yaml` с `runner: local | jenkins` (`repository-build-tasks`);
  - внешний Jenkins через `DeploymentAdapter` (`apps/server/src/jenkins_adapter.rs`) и
    два шва §4.2a (исходящий webhook, входящий Check Run API).
- Execution Fabric v2 вводит `ExecutionProvider` (`design.md`, раздел 13) как единую
  абстракцию цели исполнения.

## Решение

1. Встроенный pipeline engine (DSL, DAG-планировщик, CI Controller, crate'ы `ci`/`runner`,
   `ci-controller`) **исключается из целевой архитектуры** и из дорожной карты (фаза 6).
2. Исполнение контейнера до завершения — через `ExecutionProvider` (k8s Job, Kata,
   GPU-пул, внешний runner); CI/CD остаётся внешним, через существующие швы.
3. Граф работ внутри change'а ведёт WorkGraph (Ф1), а не pipeline DSL; стадии процесса —
   xDLC engine (эволюция product_process), а не CI-конвейер.

## Рассмотренные альтернативы

| Вариант | Почему отвергнут |
|---|---|
| Оставить как «готовый отложенный дизайн» | два конкурирующих описания исполнения (ExecutionProvider и CI Controller); читателю неясно, что строить |
| Построить сейчас | нет потребности: Jenkins и validation runtime закрывают сценарии MVP |
| Заменить Jenkins своим движком | противоречит принципу «CI/CD вне платформы» (§4.2a) без нового довода |

## Последствия

- Правка `ARCHITECTURE.md`: §3.3 (раздел про Pipeline Engine), §7 (раскладка), §8 (фаза 6),
  §5 (строка «CI executor») — задача 3.2.
- Швы check run и merge gate не меняются: они не зависели от внутреннего движка.
- Кода для удаления нет.

## Как докажем

1. `cargo metadata` не содержит `ci`/`runner`/`ci-controller`; поиск по `ARCHITECTURE.md`
   после 3.2 не находит Phase 6 как запланированной работы.
2. Сценарий «задача с проверкой → Job → check run» выполняется на существующих
   механизмах (уже проверено живым прогоном `repository-native-build-tasks` 3.2).

## Условия пересмотра

Условия из `ARCHITECTURE.md` §3.3 (состояние pipeline внутри UI платформы, нативные runner'ы
без JVM Jenkins) и новое: если `ExecutionProvider`, validation runtime и Jenkins вместе не
выражают нужную форму конвейера (fan-out/fan-in с артефактами) — тогда новый ADR, а не
возврат старого дизайна.
