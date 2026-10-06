# План реализации

Постановка принята; каждый MR содержит ближайший завершённый вертикальный срез.
V1 включает разделы 1–5. V2 редактора планируется отдельно после V1;
она не является зависимостью приёмки V1. Исполнитель каждого среза — модель
реализации уровня Sonnet; изменение решений D1–D6 — отдельное архитектурное ревью.
Перед каждой реализацией: claim → Agent Run → focused red на реальном артефакте
→ green → traced commit/MR; сборки и evidence в отдельном `.worktrees`.

## 1. Определение и просмотр без исполнения

- [x] 1.1 Реализовать контракт Git-документа и его проекцию с единым валидатором (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-001; без зависимостей; доказательство: импорт настоящего YAML отклоняет неизвестные роли/gates, циклы, недостижимые узлы и принимает корректный документ; ловушка: тест перепечатывает схему или новый документ расширяет права). Проверки и red/green: `evidence/ai-product-lifecycle-workbench-1-1.md`.
- [x] 1.2 Предъявить опубликованную версию в просмотрщике этапов и связей (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-001, REQ-PLW-004; зависит от 1.1; доказательство: red/green REST тест читает реальный документ и проверяет projection, importer тест импортирует YAML через Git, браузер показывает версию, оба tracks, переходы, роли и условия, текстовое представление доступно клавиатурой; ловушка: статическая картинка отдельно от реального документа; evidence: `evidence/ai-product-lifecycle-workbench-1-2.md`).

## 2. Запуск и реальная проекция

- [x] 2.1 Связать version-pinned execution с существующим change и идемпотентным запуском (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-002, REQ-PLW-006; зависит от 1.1, 1.2; доказательство: реальный Git importer публикует checked-in YAML, REST/MCP/UI показывают запись с закреплёнными SHA, повтор ключа возвращает прежний execution, новая публикация действует только для новых запусков; ловушка: дублируется task dispatch или версия переопределяется при restart; evidence: `evidence/ai-product-lifecycle-workbench-2-1.md`).
- [x] 2.2 Связать результаты Discovery с intent/spec и показать их в execution (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-003, REQ-PLW-004; зависит от 2.1; доказательство: ссылки на настоящие версии документа/беседы/evidence разрешимы, отрицательная гипотеза заканчивается без Delivery; ловушка: research существует только в тексте названия узла; evidence: `evidence/ai-product-lifecycle-workbench-2-2.md`).
- [x] 2.3 Отразить состояния Delivery и раскрыть coding-цепочку в просмотрщике (Luna — явный выбор пользователя вместо рекомендации Sonnet; REQ-PLW-004, REQ-PLW-005; зависит от 2.2; visits синхронно фиксируются при записи исходных объектов, GET остаётся без побочных эффектов; доказательство: API/MCP/UI совпадают на реальных attempts, checkpoint, checks и Dev versions, история переходов durable; terminal run без evidence не зелёный; ловушка: сортировка по времени заменяет parent links или raw event объявляет успех; evidence: `evidence/ai-product-lifecycle-workbench-2-3.md`).

## 3. Управление и человеческие решения

- [ ] 3.1 Провести durable pause/resume через controller и просмотрщик (Sonnet; REQ-PLW-006, REQ-PLW-007; зависит от 2.3; доказательство: пауза конкурирует с reservation, переживает restart изолированного controller, запрещает новый dispatch и показывает pausing до acknowledgement; resume сохраняет gates/версию/checkpoints; ловушка: UI paused при ещё выполняющейся работе).
- [ ] 3.2 Провести отмену принадлежащей работы без удаления результатов (Sonnet; REQ-PLW-006, REQ-PLW-007; зависит от 3.1; доказательство: cancelling → cancelled наблюдается на настоящем execution; чужой run продолжает работу, evidence/MR доступны; ловушка: cancel task выдаётся за подтверждённую остановку всех jobs).
- [ ] 3.3 Связать существующие согласования и return переходы с историей (Sonnet; REQ-PLW-003, REQ-PLW-008; зависит от 3.2; доказательство: решение на настоящей странице меняет проекцию, rework создаёт новое посещение, resume не обходит gate; ловушка: локальная кнопка approve подменяет серверное решение).

## 4. Устойчивость команд

- [ ] 4.1 Доказать авторизацию, revision conflicts и восстановление команд во всём срезе (Sonnet; REQ-PLW-002, REQ-PLW-006, REQ-PLW-007; зависит от 3.3; доказательство: реальная БД/маршруты отвергают чужой repo/object и stale command, повтор/reconciliation не дублирует dispatch; ловушка: RBAC проверен только скрытием кнопки).


### Дополнение исполнения — выполнить до сквозной приёмки 5.1

Основание: уточнение пользователя 2026-10-06 и design D8–D12. Эти задачи
дополняют текущий change; 5.1 остаётся открытой. Новые IDs требований получены
allocate_requirement_ids. Детали D8–D12 предъявляются для design-ревью до
реализации. Рекомендация моделей: архитектурная развилка Opus → Sonnet,
реализация Sonnet; Luna допустима при явном выборе пользователя.

- [ ] 4.2 Расширить версионируемый контракт стадии и импорт hooks/profile/execution binding с явной совместимостью v1 (Opus → Sonnet; REQ-PLW-009, REQ-PLW-010, REQ-PLW-011; зависит от 4.1 и design-ревью D8–D12; доказательство: настоящий Git YAML и importer отклоняют неизвестные skills/profile/backend, фиксируют версии, показывают поля REST/MCP/UI, старый execution не начинает dispatch; ловушка: role доступа используется как профиль агента или v1 автоматически запускает исторические задачи).
- [ ] 4.3 Провести текущий Kubernetes dispatch через AgentExecutionAdapter и durable invocation (Sonnet; REQ-PLW-011, REQ-PLW-012; зависит от 4.2; доказательство: controller запускает настоящий Job с traced Run, повтор outbox/restart восстанавливает одну операцию; ловушка: trait существует, а реальный dispatch продолжает прямой вызов Kubernetes).
- [ ] 4.4 Запустить готовую Discovery стадию существующим controller и принять её типизированный результат (Sonnet; REQ-PLW-009, REQ-PLW-013; зависит от 4.3; доказательство: Start → outbox → controller → агент → результат → следующий узел наблюдается через БД/REST/MCP/UI, gate блокирует Delivery; ловушка: ручная запись Discovery выдаётся за agent execution).
- [ ] 4.5 Исполнить before/main/after с pinned скилами и восстановлением фаз (Sonnet; REQ-PLW-010, REQ-PLW-012, REQ-PLW-013; зависит от 4.4; доказательство: реальные failing before/after блокируют шаг/переход, restart не повторяет completed hook, human-stage after ждёт durable решения; ловушка: неизвестный скил даёт StageSkipped или after считается необязательным).
- [ ] 4.6 Провести готовые Delivery стадии и gates через scheduler с evidence текущего посещения (Sonnet; REQ-PLW-009, REQ-PLW-012, REQ-PLW-013; зависит от 4.5; доказательство: approved spec → task DAG → coding → exact-SHA checks → реальная Dev verification → review/acceptance, rework создаёт новое посещение, pause/cancel подтверждает executor; ловушка: старые связанные MR/checks делают новое посещение зелёным).
- [ ] 4.7 Запустить агента через Jenkins adapter и восстановить потерянный submit response (Opus → Sonnet; REQ-PLW-011, REQ-PLW-012, REQ-PLW-013; зависит от 4.3 и design-ревью Jenkins dedup; доказательство: настоящий Jenkins job запускает harness, operation/run/output разрешимы, lost response/restart не создаёт второй build, cancel ждёт остановки; ловушка: Jenkins SUCCESS или idempotency parameter без уникальности считается достаточным).
- [ ] 4.8 Отправить invocation во внешнюю многоагентскую систему через согласованный адаптер (Opus → Sonnet; REQ-PLW-011, REQ-PLW-012, REQ-PLW-013; зависит от 4.3 и design-ревью протокола/доступной системы; доказательство: реальный внешний агент принимает сообщение, исполняет шаг и возвращает проверенный результат, duplicate/foreign/stale callback и unknown delivery безопасны; ловушка: HTTP ACK или echo receiver выдаётся за выполненный агентом шаг).
- [ ] 4.9 Предъявить единую проекцию всех фаз и адаптеров в workbench (Sonnet; REQ-PLW-004, REQ-PLW-010, REQ-PLW-013; зависит от 4.6, 4.7, 4.8; доказательство: браузер/REST/MCP показывают before/main/after, pinned skill/profile, Run, operation, evidence, blockers и legacy observation; ловушка: статическая карточка скрывает реально пропущенный hook).

## 5. Приёмка первой версии

- [ ] 5.1 Предъявить сквозной Discovery/Delivery прогон и evidence просмотрщика (Sonnet; REQ-PLW-001, REQ-PLW-002, REQ-PLW-003, REQ-PLW-004, REQ-PLW-005, REQ-PLW-006, REQ-PLW-007, REQ-PLW-008, REQ-PLW-009, REQ-PLW-010, REQ-PLW-011, REQ-PLW-012, REQ-PLW-013; зависит от 4.9; доказательство: реальный controller-driven пример с before/main/after и запуском агентов через Kubernetes, Jenkins и внешнюю систему, definition SHA, execution/task/run IDs, focused red/green, checks на точном SHA, фактическая Dev version, решения, пауза/возврат/отмена и браузерное наблюдение сохранены вместе; ловушка: JSON fixtures или compile заменяют запуск продукта).

Восстановление 5.1, 2026-10-05: после человеческого reopen открыт Run `509bb60e-855f-46fc-a2dc-ca4917684e17` (Codex/GPT-6 помогает завершить попытку Luna). Исправлены найденные при прогоне ошибки ownership и durable-проекции, регистрация review/rework миграции, запись новой Discovery-версии во время паузы и gate на её точное человеческое согласование. Red/green и проверки: [evidence восстановления](../../../evidence/ai-product-lifecycle-workbench-5-1-recovery.md). Сквозная приёмка runtime/Dev/browser остаётся частью 5.1; checkbox остаётся открытым.

Post-merge прогон 2026-10-05: новый Run `c42c1b6a-a074-4586-b5b8-f404f43be89f` открыл execution `bcf92b96-6655-4fbd-8590-af596df864e7` на definition SHA merged master `004557d5dd648728f79b61db14f390fa30f53195`. Два Discovery результата сохранены с Git и conversation источниками; browser viewer и REST routes ответили успешно; pause/resume подтверждены на execution. Evidence: [отчёт](evidence/task-5.1-merged-runtime-20261005.md), [JSON](evidence/task-5.1-merged-runtime-20261005.json), [снимок viewer](evidence/task-5.1-merged-runtime-browser.png). Build-info не сообщает SHA backend binary или Dev version; specification plan, Dev verification, review и acceptance ещё отсутствуют. Задача остаётся `in_progress`, checkbox открыт.

## Вторая версия — редактор (не задачи V1)

После приёмки V1 отдельная постановка редактора: редактирование стадий/переходов,
ролей и условий того же документа, сравнение версий, общий валидатор, draft MR,
публикация человеком и доказательство сохранения версии текущего execution.
Задачи редактора не адоптируются этой постановкой.
