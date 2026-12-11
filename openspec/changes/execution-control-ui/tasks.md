# План реализации Execution Control UI

Основание: [design.md](design.md), [proposal.md](proposal.md). Focused implementation correction к SDEL L4 (4.1/4.2
частично), не дублирует REQ-SDEL-004/005. Модель: Sonnet. Платных прогонов нет.

## 1. Backend — read surface и change hold

- [ ] 1.1 `GET /repos/{id}/changes/{change_id}/view` отдаёт execution state: change-level `execution_release` (+at/by/reason), per-task `execution_release` и `effective_execution_release`; принятие/adoption выводятся из существующих полей. (`apps/server/src/change_view.rs`; Sonnet; без зависимости; REQ-ECU-001; доказательство: серверный тест — held change и task hold видны в ответе; ловушка: второй resolver eligibility во frontend.)
- [ ] 1.2 Change-level hold: `hold_execution_for_change` в `crates/metadata/src/agent_task.rs` (UPDATE `repository_change.execution_release='held'`) + маршрут `POST /repos/{id}/repository-changes/{change_id}/execution-hold` + handler, person-only (`apps/server/src/agent_tasks.rs`, `routes/agents.rs`). (Sonnet; зависит от 1.1; REQ-ECU-002; доказательство: тест — change hold ставится/снимается, agent→403; ловушка: новый обход авторизации.)

## 2. Frontend — карточка и действия

- [ ] 2.1 `web/src/api.ts`: `holdChangeExecution`, `releaseChangeExecution`, `holdTaskExecution`, `releaseTaskExecution`; расширить типы change view execution-полями. (Sonnet; зависит от 1.2; REQ-ECU-001; доказательство: тип-чек и юнит на парсинг; ловушка: смешать с `releaseTask` (claim release).)
- [ ] 2.2 `ExecutionControlCard.tsx` на `RepoChangeViewPage`: принят/adopted/held/released, число задач, какие станут выполнимыми, блокеры, причина hold, Owner Action; per-task effective state; предупреждение о возможном авто-dispatch перед release; i18n ru/en. (Sonnet; зависит от 2.1; REQ-ECU-003; доказательство: component-тест — held показывает причину и действие; ловушка: показать неизвестное как eligible.)
- [ ] 2.3 Обработка 403/409/сеть + повторный GET после действия (durable, не оптимистично). (Sonnet; зависит от 2.2; REQ-ECU-003; доказательство: component-тест — ошибка API не даёт ложный `released`, 409 перечитывает состояние; ловушка: оптимистичное «released».)

## 3. Доказательство

- [ ] 3.1 Component/юнит: held change показывает причину+действие; авторизованный release обновляет состояние; unauthorized/agent получают отказ; task hold переживает change release; task release не обходит change hold; dependencies продолжают блокировать; после reload — durable state; ошибка API без ложного released. (Sonnet; зависит от 2.3; REQ-ECU-001…003; доказательство: red→green, §4b — тест читает реальный ответ/DOM; ловушка: тест-копия вместо реального артефакта.)
- [ ] 3.2 Browser/E2E (Playwright) на развёрнутом стенде: screenshots до и после release. (Sonnet; зависит от 3.1; REQ-ECU-003; доказательство: e2e-спек + скриншоты; ловушка: только unit без реального UI.)

## 4. Bootstrap и review

- [ ] 4.1 Bootstrap: однократный person-only REST release задач этого change владельцем (точная инструкция, без передачи токена агенту, без обхода `token_kind`); подтвердить отсутствие непредусмотренного managed dispatch. (Sonnet; зависит от merge+adoption; REQ-ECU-002; доказательство: change released, задачи claimабельны внешним агентом; ловушка: managed dispatch вместо внешнего агента.)
- [ ] 4.2 Engineering Review: implementation MR, base/head SHA, матрица REQ-ECU→реализация→тесты, red→green, регресс, отсутствие обхода гейтов. (Sonnet; зависит от 3.2; REQ-ECU-001…003; доказательство: review-пакет; ловушка: merge до review.)

DAG: 1.1 → 1.2 → 2.1 → 2.2 → 2.3 → {3.1, 3.2} → 4.1 → 4.2.
