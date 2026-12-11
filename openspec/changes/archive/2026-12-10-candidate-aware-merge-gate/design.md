# Design: candidate-aware-merge-gate

## Контекст

`required_scenario_blockers` (`apps/server/src/spec_traceability.rs:164`) — единственное место,
порождающее строку гейта `required scenario "…" (REQ-…) has missing verification`. Оно читает
дельту из `spec_change_delta` (проекция default-ветки) и смотрит check-runs только по head-SHA.
`spec_change_delta` пишут два пути: `spec_import` на push в default-ветку (`spec_import.rs:204`,
`:220 is_default_branch`) и adoption из «current selected source snapshot». Читатель дерева от
произвольного SHA уже есть: `parse_changes_tree` (`spec_import.rs:544`) через `parse_line_changes`
(`spec_api.rs:1799`). Устойчивой идентичности сценария в контракте нет: `scenario_key`
(`crates/spec/src/task_graph.rs:497`) — SHA-256 от id/текстов, то есть отпечаток содержимого, а не
идентичность. Этот change разделяет идентичность и отпечаток, вводит явное разрешение baseline для
amendment/new-change, полный предикат переиспользования evidence и переводит гейт на pinned-снимок
candidate против pinned baseline.

## Решения

### D1. Candidate и baseline — pinned-координаты на всё время оценки

Гейт фиксирует **один** набор координат до начала оценки и не перечитывает их внутри неё: id MR,
source head-SHA (SHA оценки candidate), **target-base-SHA** (принятый снимок целевой ветки, от
которого строится MR), имя целевой ветки, baseline-SHA, `repo_id`, линию (`line_key`), `slug`. Весь
разбор candidate и вся оценка evidence идут по этим pinned-значениям. Смена любой из координат
source head-SHA / target-base-SHA / имени целевой ветки во время или после оценки обесценивает
результат и его approval-evidence: требуется новая оценка на новых координатах.

### D2. Разрешение baseline: amendment против нового change, плюс принятые обязательства

- **Amendment** (есть принятый снимок того же `(slug, line_key)`): baseline = последний принятый
  снимок этого change, идентифицированный `spec_change_id` и `created_from_sha`; candidate-дельта
  сравнивается с ним.
- **Новый change** (нет принятого снимка того же `(slug, line_key)`): baseline = принятая
  spec-проекция (`openspec/specs/`) на pinned `target-base-SHA`; своей прежней дельты нет, поэтому
  каждый обязательный сценарий candidate классифицируется как `added`.
- **Принятые обязательства не обходятся новым slug**: для каждого требования, которое candidate
  MODIFIED, REMOVED или переименовывает, в baseline добавляются обязательные сценарии этого
  требования из `openspec/specs` на target-base-SHA — их удаление/понижение требует авторизации.
- **Fail-closed**: amendment с неразрешимым или неоднозначным принятым снимком (несколько снимков
  на `(slug, line)`, либо `created_from_sha` не разрешается в commit) — явный блокер, а не
  «baseline пуст». То же для нового change, чей `target-base-SHA` не разрешается.

### D3. `scenario_id`: provisional → allocated без потери continuity

Идентичность — `scenario_id` в двух формах: provisional `PROV-SCEN-<requirement_id>-<name>`
(детерминированная, пока токен не выделен) и allocated (стабильный токен `<!-- scenario-id: … -->`,
выделяемый существующим аллокатором id). Выделение фиксируется записью
`scenario_id_allocated { provisional → allocated }`. Каноническая идентичность
`canonical_scenario_id = allocation.resolve(declared)`, поэтому замена provisional на allocated у
**неизменённого** сценария сохраняет ту же идентичность и читается как `unchanged`, а не
remove+add. Уникальность — в capability; дубль — ошибка разбора.

### D4. Версионированный детерминированный отпечаток

`scenario_fingerprint = "cag-fp/1:" || sha256(canonical serialization)`. Сериализация
детерминирована: фиксированный порядок полей (`capability_id`, `requirement_id`,
`canonical_scenario_id`, каноническое имя, канонический текст, `required` флаг, упорядоченные
`verify:`-инструкции), канонизация текста через `canonical_markdown` (тот же, что `scenario_key`),
сортировка `verify:` по `context`. Префикс версии `cag-fp/1:` делает изменение состава полей
обнаружимым: при смене версии прежние отпечатки не равны новым, evidence считается устаревшим.

### D5. Классы сравнения

По `canonical_scenario_id` сопоставляются candidate↔baseline:

- **added** — id только в candidate: обязательный сценарий требует evidence на candidate-SHA.
- **modified** — id в обоих, `scenario_fingerprint` разошёлся: новое evidence на candidate-SHA.
- **unchanged** — id в обоих (включая provisional→allocated по D3), отпечаток совпадает:
  переиспользование только по предикату D6.
- **removed** — id только в baseline: без авторизации (D7) остаётся обязательным.
- **downgraded** — id в обоих, `required` сменился true→false: без авторизации enforcement
  не снимается.

### D6. Evidence — только на точном candidate-SHA (Stage A)

SHA оценки candidate — pinned source head-SHA. Evidence принимается **только** при одновременном
выполнении всего ниже; иначе сценарий не `passed` и требует прогона на candidate-SHA:

1. `implementation_sha == candidate_sha` (необходимое, но не достаточное условие);
2. `canonical_scenario_id` и полный `scenario_fingerprint` совпадают;
3. `verification_context` (и `command`) совпадают;
4. provenance доверенная (requirement_id, scenario_id, context, task_id, implementation_sha);
5. результат успешный, актуальный, не отозванный.

Cross-SHA reuse (evidence с SHA-предка) в Stage A **не реализуется** — отдельное будущее улучшение,
в текущий DAG не входит.

### D7. Снятие обязательства — содержательная авторизация, с trace

Удаление или понижение принятого обязательного сценария — только через существующее human
approval, **относящееся к конкретным согласуемым фактам**: согласующий видит точный набор
removed/downgraded, rationale и привязку к pinned candidate-снимку, и одобрение относится к этому
набору и pinned-координатам. Обычное одобрение MR без этих фактов недостаточно. Факт фиксируется
provenance (`required_scenario_removed`/`downgraded`: автор, причина, candidate-SHA,
`canonical_scenario_id`, ссылка на MR). Отдельного owner-override нет.

### D8. Fail-closed

Явный блокер (не молчаливый проход и не fallback на accepted) когда: candidate-дерево не читается
или не парсится; `slug`/линия не разрешаются; source→baseline-привязка неоднозначна; baseline не
разрешается (D2); ссылки на снимки несовместны/устарели; pinned-координаты сменились во время
оценки.

### D9. Прочие гейты неизменны

`architecture/conformance`, структурный `spec/traceability`, `agent/validate`, approvals, linked
tasks, branch protection и merge policy остаются как есть; candidate-aware меняет только источник
сценариев в `required_scenario_blockers`.

### D10. Границы Stage A / Stage B — Stage B внешний, не в DAG этого change

- **Stage A (этот change)**: механизм и тесты candidate-aware; свои сценарии объявлены
  **без** `acceptance: required`; существующие обязательные проверки сохраняются; отдельный MR
  проходит существующий гейт без исключений; отдельный deploy. Stage A полностью завершаем без
  материализации задач Stage B.
- **Stage B (внешний follow-on milestone)**: отдельный OpenSpec change, adoption, MR и критерии
  приёмки, после принятия и развёртывания Stage A; вводит обязательные acceptance-сценарии
  capability (`acceptance: required` + `verify:` вместе с тестом), оценивается развёрнутым
  candidate-aware гейтом. Задачи Stage B в `tasks.md` этого change **не включаются**.
