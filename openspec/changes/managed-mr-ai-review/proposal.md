# Why

REQ-CR-026 требует отклонять циклы и версионировать процесс, но текущая `AiReviewProcess` хранит только `Vec<AiReviewProcessStage>` без идентификаторов переходов (`crates/metadata/src/ai_review.rs:24-43`); worker выбирает `current_stage` и затем увеличивает индекс (`apps/server/src/ai_review_worker.rs:611-695`). Цикл сейчас невозможно представить в API, поэтому линейная валидация не доказывает требование. Пользователь выбрал DAG и уточнил, что условие выбирает режим ветвления (message:11).

Уже слитый MR `f6ace4a4-c6ab-42d5-a3e3-65723366f766` (`8a4ea08bf773b51610bf45883f49d7e32108e284`) содержит bounded diff, coverage, фильтры и durable dry-run. Coverage строится в `crates/agentgw/src/gateway/review_context.rs:357-367`, фильтр и тесты исключений находятся в `:562-620`. Dry-run API закрепляет снимок и версию процесса и пишет audit (`apps/server/src/ai_review_admin.rs:898-1018`); worker сохраняет findings и завершает dry-run до обычного publisher (`apps/server/src/ai_review_worker.rs:704-723`). Продолжение не дублирует эти изменения: оно закрывает графовую модель, path policy и недостающие реальные проверки.

# What changes

Уточнить существующий REQ-CR-026: процесс — DAG с устойчивыми ID и явными переходами. Условие группы выбирает режим `parallel` или `exclusive`, предикаты выбирают подходящие ветви; parallel запускает все подходящие, exclusive требует ровно одну, join ждёт только активированные входы. Условия декларативны и опираются на закреплённые результаты предыдущих стадий. Язык выражений и разрешённые поля определить до реализации. REQ-CR-027 сохранить.

Обновить D9/D12 и добавить D13 в design.md: условная маршрутизация и политика путей репозитория с fallback-исключениями. Заменить 4.7 тремя задачами: граф/редактор/worker/валидация/версии; bounded diff и coverage поверх слитого MR; интеграционная проверка исторического dry-run с audit/usage/findings и запретом MR-публикаций. Старую задачу 4.7 автоматически не разблокировать.

# Impact

Затронуты `code-review` (уточнение REQ-CR-026, сохранение REQ-CR-027), OpenSpec `design.md`, `tasks.md`, модель процесса `crates/metadata/src/ai_review.rs`, admin/editor API и UI, worker `apps/server/src/ai_review_worker.rs`, diff-контекст `crates/agentgw/src/gateway/review_context.rs` и интеграционные тесты server. Зависимость — задача 3.1 и уже слитый MR `f6ace4a4-c6ab-42d5-a3e3-65723366f766`; готовые фильтры и dry-run переиспользуются.