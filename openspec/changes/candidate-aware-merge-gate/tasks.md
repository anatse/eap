# План реализации Candidate-aware Merge Gate

Основание: [design.md](design.md), [proposal.md](proposal.md). Два отдельных среза (Stage A — этот
change; Stage B — отдельный follow-on). Механизм и тесты приземляются вместе; `acceptance: required`
+ `verify:` — только в Stage B, вместе с тестом (урок bootstrap-deadlock из SDEL). Модель: Sonnet.
Платных прогонов нет.

## 1. Идентичность и отпечаток сценария

- [ ] 1.1 `scenario_id`: provisional `PROV-SCEN-<requirement_id>-<name>` + allocated токен `<!-- scenario-id: … -->`; запись allocation `scenario_id_allocated { provisional → allocated }`; `canonical_scenario_id = allocation.resolve(declared)`; парсер (`crates/spec/src/parser.rs`), уникальность, дубль — ошибка; render/archive переносят id. (Sonnet; без зависимости; REQ-CAG-003; доказательство: red→green — выделение allocated id у неизменённого сценария читается как unchanged, а не remove+add; ловушка: вывести id из текста.)
- [ ] 1.2 `scenario_fingerprint` версионированный: `"cag-fp/1:" || sha256(каноническая сериализация)` с фиксированным порядком полей, `canonical_markdown`, сортировкой `verify:`; смена версии префикса обесценивает прежнее evidence. (Sonnet; зависит от 1.1; REQ-CAG-003; доказательство: тест — смена `verify:` меняет fingerprint при том же тексте; смена версии `cag-fp/N` делает прежний отпечаток неравным; ловушка: хэшировать только текст.)

## 2. Pinned-координаты, baseline и сравнение

- [ ] 2.1 `required_scenario_blockers` читает candidate из `parse_changes_tree` по source head-SHA и фиксирует все координаты (id MR, source head-SHA, target-base-SHA, имя целевой ветки, baseline-SHA, repo_id, линия, slug); смена source head-SHA/target-base-SHA/ветки обесценивает оценку. (Sonnet; зависит от 1.2; REQ-CAG-001; доказательство: red→green — сценарий из head-SHA MR, которого нет в проекции, оценивается; смена любой pinned-координаты обесценивает результат; ловушка: читать `spec_change_delta` или `resolve_head`.)
- [ ] 2.2 Baseline: amendment → последний принятый снимок `(slug, линии)`; новый change → принятая spec-проекция на pinned target-base-SHA; для MODIFIED/REMOVED/переименованных требований в baseline добавляются принятые обязательные сценарии из `openspec/specs` на target-base-SHA; неоднозначный/неразрешимый amendment — fail-closed. (Sonnet; зависит от 2.1; REQ-CAG-002; доказательство: тесты — amendment сравнивается со своим снимком, новый change с проекцией target-base-SHA, новый slug не удаляет обязательный сценарий существующего требования без авторизации, два снимка/битый created_from_sha блокируют; ловушка: пустой baseline при неразрешившемся change.)
- [ ] 2.3 Классы added/modified/unchanged/removed/downgraded по `canonical_scenario_id`+`scenario_fingerprint`. (Sonnet; зависит от 2.2; REQ-CAG-004; доказательство: тесты — новый/изменённый/неизменённый/rename→remove+add; ловушка: сопоставление по имени.)

## 3. Evidence и авторизация

- [ ] 3.1 Evidence — только exact-SHA (D6): принимается при `implementation_sha == candidate_sha` + совпадении identity/fingerprint/context + доверенной provenance + успешном/актуальном/неотозванном результате; cross-SHA reuse не реализуется. (Sonnet; зависит от 2.3; REQ-CAG-005; доказательство: тесты — чужой SHA, изменённая команда, разошедшийся fingerprint при равном SHA, отозванное не проходят; точный SHA проходит; ловушка: принять evidence с SHA-предка или перезаписать его как candidate-SHA.)
- [ ] 3.2 Авторизация removed/downgraded — содержательная (D7): согласующий видит точный набор removed/downgraded + rationale + привязку к pinned candidate-снимку; обычное одобрение MR без этих фактов недостаточно; provenance (`required_scenario_removed`/`downgraded`: набор, причина, candidate-SHA, canonical_scenario_id, MR); отдельного override нет. (Sonnet; зависит от 2.3; REQ-CAG-006; доказательство: тесты — удаление без одобрения набора держит, обычное одобрение MR недостаточно, содержательное одобрение трассируется; ловушка: молча снять enforcement.)
- [ ] 3.3 Fail-closed: кривое дерево, неоднозначная привязка, неразрешимая identity/baseline, смена pinned-координат во время оценки. (Sonnet; зависит от 2.1, 2.2; REQ-CAG-007; доказательство: тесты — кривое дерево/два снимка/смена головы или target-base блокируют; ловушка: молчаливый fallback на accepted.)

## 4. Неизменность прочих гейтов

- [ ] 4.1 Регресс: `architecture/conformance`, структурный `spec/traceability`, `agent/validate`, approvals, linked tasks, branch protection, merge policy обязательны; candidate-aware меняет только источник сценариев. (Sonnet; зависит от 2.1, 2.2, 2.3, 3.1, 3.2, 3.3; REQ-CAG-008; доказательство: тест — `agent/validate` упал ⇒ blocked, linked task открыт ⇒ blocked; ловушка: замена `merge_gate::evaluate`.)

## 5. Тесты и разделённые этапы

- [ ] 5.1 Тесты (список Owner + C1–C4): новый обязательный; изменённый обязательный; неизменённый с evidence на точном SHA; неизменённый с mismatched (fingerprint/context разошлись); required→optional; удаление обязательного; сдвиг head-SHA; кривое дерево; неоднозначная привязка; регресс прочих гейтов; provisional→allocated миграция; версия fingerprint; amendment-против-new baseline; pin target-base-SHA и его смена; MODIFIED/REMOVED требование тянет принятые обязательства и новый change не удаляет обязательный сценарий существующего требования без авторизации; содержательная авторизация (обычное одобрение MR недостаточно); exact-SHA (чужой SHA и совпадение SHA недостаточно). (Sonnet; зависит от 4.1; доказательство: каждый red→green, §4b — тест читает реальное дерево; ловушка: тест, переписывающий дельту в копии.)
- [ ] 5.2 Stage A (этот change): механизм + тесты, свои сценарии без `acceptance: required`, существующие проверки сохраняются, отдельный MR через существующий гейт без исключений, отдельный deploy; Stage A полностью завершаем без задач Stage B. (Sonnet; зависит от 5.1; REQ-CAG-008; доказательство: существующий гейт зелёный без исключений; ловушка: ввести обязательный сценарий capability в Stage A.)

DAG: 1.1 → 1.2 → 2.1 → 2.2 → 2.3 → {3.1, 3.2, 3.3} → 4.1 → 5.1 → 5.2.
Stage A = задачи 1.1–5.2 (этот change). Stage B — внешний follow-on milestone (отдельный change, adoption, MR); в tasks.md и DAG этого change не входит.
