> **Сужение, 2026-11-12** (PDD-D16, `proof-driven-delivery`). REQ-ACI-039 и задачи 5.1–5.3 перенесены в change `scenario-evidence-contract`: команды теста по путям объявляются в `.platform/tasks.yaml`, а не в `.platform/agent.yaml`. REQ-ACI-002…024 теперь в принятой спеке `openspec/specs/agent-coding-iteration/` (кроме 006 и 007).

# Повторная попытка управляемого агента использует итог предыдущей и советника

## Why

Живой пример — задача `3ccbb660-2f5c-4edf-a7c0-f582a778e6f7` (небольшая UI-правка в
`web/src/components/models/ModelsPanels.tsx`, профиль `openai-compatible-coding-worker@67`,
`deepseek-v4.1-flash`, процесс `weak-model-cycle`). Три попытки подряд (`b1ec0776`, `431f9a48`,
`0f22c013`) закончились одним и тем же `test_not_red: the write_test stage named no evidence test`,
каждая около 10 минут и 0,5–1,2 кредита. Журналы (`get_agent_run_journal`) и код на master
`2d23ea5c4` показывают пять причин; две из них отличаются от исходной гипотезы.

1. **Урок вообще не доходит до задач operations-change.** У run'ов этой задачи `spec_change_id = null`
   (задача заведена под operations-change `440f8f5b`). Для такого run'а Context Pack собирает
   `build_context_pack` (`crates/agentgw/src/gateway/context.rs:128`) — схема v1 без
   `authoritative.previous_attempt`; урок считается только в `build_multi_context_pack` (`:234`).
   В журналах попыток 2 и 3 нет ни слова о предыдущей попытке, `previous_failure` пуст, поэтому не
   срабатывают ни вариант навыка (`put_skill_variant`, `apps/agent-controller/src/worker.rs:4376`),
   ни советник по провалу (`consult_for_stage`, `:4360`). Для задач spec-change урок доходит, но
   беден: Context Pack несёт класс и данные `agent_run_failure`, а урок `test_not_red`
   (`crates/agent-controller/src/lesson.rs`, ветка `test_not_red`) цитирует только `output_tail`;
   `reply_tail`, который воркер кладёт в данные (`worker.rs:3775`), выбрасывается. Написанные файлы и
   diff не передаются никогда. `struct PreviousFailure { class, run_id }` (`worker.rs:2100`) —
   только выбор варианта и вопроса советнику, сам урок идёт текстом в prompt.
2. **Модель тест назвала — отказ прячет причину.** Все три попытки закончились JSON вида
   `{"test": {"package": "web", "name": "admission progress hint: shown while a propose check …"}}`
   (`b1ec0776` seq 50, `431f9a48` seq 72, `0f22c013` seq 138). `parse_evidence_naming`
   (`worker.rs:2306`) отвергает имя, потому что `plain_test_identifier` (`:2296`) допускает только
   ASCII-буквы, цифры и `_:-.`, и возвращает `Missing`; в summary и уроке это «named no evidence test».
3. **Названный тест всё равно нечем запустить.** В репозитории нет `.platform/agent.yaml`
   (design.md §21 `agent-coding-iteration`), команда теста доказательства — умолчание
   `cargo test -p {package} {name}` (`worker.rs:2241`), а `node`, `npm`, `npx` воркеру запрещены
   (`431f9a48` seq 52, 56, 60: «command node is not allowed by the worker profile»). Путь A
   REQ-ACI-015 для TS-теста в этой конфигурации недостижим: задача была невыполнима до первого
   вызова модели, но цепочка узнала это только тремя попытками.
4. **Повтор начинает с нуля.** Воркер снимает checkpoint перед каждым запросом модели вместе с
   файлами (`worker.rs:2630–2720`; у `b1ec0776` последний checkpoint несёт
   `admissionHint.test.ts`), но `get_best_checkpoint` (`crates/agentgw/src/tools/agent_run.rs:242`)
   отбрасывает checkpoint ступени 0 и даёт продолжение только после `provider_unavailable`.
   Попытка 3 в стадии `write_test` поменяла ещё и `ModelsPanels.tsx` и обе локали (seq 136) —
   продуктовый код до красного теста; такое продолжать нельзя.
5. **Советник и остановка.** Советник зовётся только на `plan` и на `edit` после провала
   (`worker.rs:4360`); провалы `write_test`/`prove_red` его не получают. Если deployment советника
   не `ready`, `advisor_for_run` (`apps/agent-controller/src/lib.rs:1788`) молча даёт `None`, а воркер
   сообщает `advisor_refused` с неверной причиной «the profile names no advisor»
   (`apps/agent-controller/src/worker_advisor.rs:65`), и только если дошёл до `plan`; в этой цепочке
   до `plan` не дошла ни одна попытка, события нет вовсе. Остановка по повтору класса есть только
   для `plan_invalid` (`apps/server/src/managed_job_intents.rs:1208`, REQ-ACI-017).

## What changes

Новые требования capability `agent-coding-iteration` (REQ-ACI-034…040), только ADDED:

- **Хэндофф повтору (REQ-ACI-034).** Следующая попытка любой задачи — spec-change и
  operations-change — получает данные предыдущей: класс, стадию, причину, хвост ответа модели,
  список файлов и ограниченный diff последнего checkpoint. Данные считает платформа из checkpoint,
  а не из отчёта воркера; секреты маскируются; в prompt они идут цитатой, не инструкцией.
- **Продолжение вместо повторения (REQ-ACI-035).** После собственного провала до стадии правки
  попытка поднимает файлы тестов предыдущей и начинает заново ту стадию, на которой та упала;
  изменённый до красного теста продуктовый код отбрасывается, другая база — чистый старт.
  Механизм — продолжение model-limit-continuation (REQ-ACI-027), а не новый.
- **Советник на стадии провала (REQ-ACI-036)** — в том числе `write_test` и `prove_red`, в пределах
  `advisor_consultations_per_attempt`; ответ — сообщение в истории.
- **Неподключённый советник виден (REQ-ACI-037):** контроллер называет причину, воркер сообщает её
  событием в начале попытки.
- **Ответ `write_test` без принятого имени (REQ-ACI-038):** причина отказа названа, одна повторная
  подсказка формата внутри попытки, затем класс с причиной.
- **Тест запускается командой своего стека (REQ-ACI-039):** команда теста доказательства
  выбирается по пути файла теста; область правки без подходящей команды останавливает цепочку до
  первого вызова модели с запросом настройки.
- **Один класс дважды подряд завершает профиль (REQ-ACI-040)** — обобщение правила `plan_invalid`
  на остальные собственные классы, через тот же ledger `managed_job_retry` и `escalation_depth`.
- **Вариант навыка для `test_not_red`** — новая версия `process-definition` и skill-set в каталоге,
  без кода (REQ-ACI-003 уже покрывает механизм).

## Impact

- Capability: `agent-coding-iteration` (ADDED REQ-ACI-034…040). Опирается на REQ-ACI-002, 003, 011,
  014, 015, 016, 017 (change `agent-coding-iteration`, не заархивирован), REQ-ACI-025…030 (принято,
  архив `model-limit-continuation`), REQ-ACI-031…033 (`write-test-stubs`, `write-test-visibility`),
  REQ-MAR-001 (`managed-agent-operability`, диагностика границ).
- Порядок архивации: этот change архивируется после `agent-coding-iteration` или вместе с ним —
  его требования ссылаются на REQ-ACI-002…017, которые ещё не в `openspec/specs/`.
- Не пересекается с открытыми задачами `agent-coding-iteration` 6.1–6.4 и 7.1 (по платформе
  `open`, `start_not_before` 2026-11-24): перенос урока в заметку профиля, синтез уроков в дельту и
  измерение — межцепочечная адаптация; здесь — передача внутри одной цепочки. 8.7 (`in_progress`)
  не трогается. Задачи 3.3 и 5.1 по платформе `done`, хотя в `tasks.md` не отмечены.
- Код: `crates/agentgw/src/gateway/context.rs`, `crates/agentgw/src/tools/agent_run.rs`,
  `crates/agent-controller/src/lesson.rs`, `apps/agent-controller/src/{worker.rs,worker_advisor.rs,
  worker_context.rs,lib.rs}`, `apps/server/src/managed_job_intents.rs`; конфигурация
  `.platform/agent.yaml`; каталог (`process-definition` `weak-model-cycle`, новый skill-set).
- Совместимость контроллер ↔ воркер ↔ сервер — design.md D9: новые поля необязательны, новые
  ответы сервер даёт только воркеру, который их запросил.
- Руководство: раздел о цепочке попыток (13.x) — урок, продолжение, советник, остановка.
