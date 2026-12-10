# candidate-aware-merge-gate Specification

## Purpose

Чтобы Merge Gate оценивал обязательные сценарии change по точному неизменяемому pinned-снимку
candidate (source head-SHA MR) против явно разрешённого baseline (принятый снимок того же change
для amendment, принятая проекция target-base-SHA для нового change), различая устойчивую
идентичность сценария и версионированный отпечаток содержимого, переиспользуя evidence только по
полному предикату, — и чтобы изменение принятой дельты не попадало в bootstrap-deadlock и не
снимало принятых обязательств молча.

## ADDED Requirements

### Requirement: Гейт читает pinned-снимок и фиксирует все координаты оценки
<!-- id: REQ-CAG-001 -->
Merge Gate MUST вычислять обязательные сценарии из точного неизменяемого source head-SHA MR,
разобранного `parse_changes_tree`, и фиксировать до оценки id MR, source head-SHA, **target-base-SHA**,
имя целевой ветки, baseline-SHA, `repo_id`, линию и `slug`. Весь разбор и вся оценка MUST идти по
этим pinned-значениям. Смена source head-SHA, target-base-SHA или имени целевой ветки MUST
обесценивать результат и approval-evidence.

#### Scenario: Гейт читает дерево source head-SHA
- **WHEN** source head-SHA MR равен `X`, а дельта change в `X` объявляет сценарий обязательным
- **THEN** гейт оценивает сценарий по тексту из `X`, а не из принятой проекции

#### Scenario: Смена source head-SHA обесценивает оценку
- **WHEN** evidence и разбор получены для `X`, а source head-SHA к концу оценки стал `Y`
- **THEN** результат для `X` не авторизует `Y`, требуется пересчёт

#### Scenario: Смена target-base-SHA обесценивает оценку
- **WHEN** target-base-SHA изменился после фиксации координат
- **THEN** прежняя оценка и её approval-evidence недействительны для нового base

#### Scenario: Смена целевой ветки обесценивает оценку
- **WHEN** имя целевой ветки изменилось после фиксации
- **THEN** прежняя оценка не применяется к новой ветке

### Requirement: Baseline разрешается по amendment и новому change раздельно
<!-- id: REQ-CAG-002 -->
Baseline MUST разрешаться раздельно: для amendment (есть принятый снимок того же `(slug, линии)`)
— последний принятый снимок change (`spec_change_id`/`created_from_sha`); для нового change — принятая
spec-проекция на pinned `target-base-SHA`. Сверх того, для каждого требования, которое candidate
MODIFIED, REMOVED или переименовывает, baseline MUST включать принятые обязательные сценарии
соответствующего требования из `openspec/specs` на pinned `target-base-SHA`: новый `slug` MUST NOT
обходить принятые обязательства. Неразрешимый или неоднозначный amendment MUST fail-closed.

#### Scenario: Amendment сравнивается с принятым снимком change
- **WHEN** change принят в снимке `B`, а MR несёт candidate `C` того же `(slug, линии)`
- **THEN** сравнение идёт между `C` и `B`

#### Scenario: Новый change сравнивается с проекцией target-base-SHA
- **WHEN** у `(slug, линии)` нет принятого снимка, а target-base-SHA = `T`
- **THEN** baseline — принятая spec-проекция на `T`, все обязательные сценарии candidate — `added`

#### Scenario: MODIFIED/REMOVED требование тянет принятые обязательства
- **WHEN** candidate MODIFIED или REMOVED требование, у которого в `openspec/specs` на target-base-SHA есть обязательные сценарии
- **THEN** эти сценарии входят в baseline и удаление/понижение каждого требует авторизации REQ-CAG-006

#### Scenario: Новый change не может удалить обязательный сценарий существующего требования
- **WHEN** новый change (новый `slug`) удаляет обязательный сценарий принятого требования без авторизации
- **THEN** гейт держит обязательство и блокирует, а не пропускает из-за нового slug

#### Scenario: Неоднозначный amendment fail-closed
- **WHEN** для amendment находятся несколько принятых снимков того же `(slug, линии)` или `created_from_sha` не разрешается
- **THEN** гейт fail-closed, а не подставляет пустой baseline

### Requirement: Сценарий имеет provisional/allocated идентичность и версионированный отпечаток
<!-- id: REQ-CAG-003 -->
Сценарий MUST иметь `scenario_id` (provisional `PROV-SCEN-<requirement_id>-<name>` или allocated
стабильный токен), с канонической идентичностью `canonical_scenario_id = allocation.resolve(declared)`
по записи `scenario_id_allocated { provisional → allocated }`. Замена provisional на allocated у
неизменённого сценария MUST читаться как `unchanged`. `scenario_fingerprint` MUST быть
версионированным (`cag-fp/1:` + SHA-256) по детерминированной канонической сериализации
нормативных полей (capability_id, requirement_id, canonical_scenario_id, имя, текст, required,
упорядоченные `verify:`).

#### Scenario: Правка текста не меняет идентичность
- **WHEN** сценарий `S` меняет текст, но сохраняет `scenario_id`
- **THEN** сценарий распознаётся как `modified`, а не новый

#### Scenario: Выделение allocated id не даёт remove+add
- **WHEN** неизменённый сценарий меняет `PROV-SCEN-…` на allocated токен, и запись allocation есть
- **THEN** гейт видит `unchanged`, а не `removed`+`added`

#### Scenario: Переименование без переноса id читается как remove+add
- **WHEN** сценарий baseline `S` переименован в candidate без `scenario_id`
- **THEN** гейт видит `removed S` + `added`

#### Scenario: Дубликат scenario_id отклоняется
- **WHEN** два сценария capability объявляют один `scenario_id`
- **THEN** разбор дельты отклоняется, а не сопоставляется вслепую

#### Scenario: Смена версии отпечатка обесценивает прежнее evidence
- **WHEN** версия canonicalization отпечатка сменена (`cag-fp/1` → `cag-fp/2`)
- **THEN** прежние отпечатки не равны новым, evidence считается устаревшим

### Requirement: Сравнение различает added, modified, unchanged, removed, downgraded
<!-- id: REQ-CAG-004 -->
Гейт MUST классифицировать сценарии по `canonical_scenario_id`/`scenario_fingerprint`: added/modified
обязательные требуют evidence на candidate-SHA; unchanged переиспользуют evidence только по
REQ-CAG-005; removed/downgraded принятого обязательного не снимают enforcement без авторизации
(REQ-CAG-006).

#### Scenario: Новый обязательный сценарий требует candidate-evidence
- **WHEN** `canonical_scenario_id` есть только в candidate и сценарий обязателен
- **THEN** гейт требует прошедшее evidence на candidate-SHA

#### Scenario: Изменённый обязательный сценарий требует candidate-evidence
- **WHEN** `canonical_scenario_id` совпадает, но `scenario_fingerprint` разошёлся
- **THEN** прежнее evidence не засчитывается

#### Scenario: Неизменённый сценарий переиспользует evidence по предикату
- **WHEN** id и отпечаток совпадают с baseline, а evidence проходит REQ-CAG-005
- **THEN** сценарий `passed`

#### Scenario: Понижение обязательности держит enforcement
- **WHEN** принятый обязательный сценарий в candidate стал необязательным
- **THEN** гейт показывает `downgraded` и держит enforcement до авторизации REQ-CAG-006

#### Scenario: Удаление обязательного сценария держит enforcement
- **WHEN** принятый обязательный `canonical_scenario_id` отсутствует в candidate
- **THEN** гейт показывает `removed` и держит enforcement до авторизации REQ-CAG-006

### Requirement: Evidence принимается только на точном candidate-SHA
<!-- id: REQ-CAG-005 -->
Evidence MUST приниматься только когда `implementation_sha == candidate_sha` (pinned source
head-SHA), при совпадении `canonical_scenario_id`, полного `scenario_fingerprint` и
`verification_context`/`command`, при подтверждённой доверенной provenance и успешном, актуальном,
не отозванном результате. Совпадение SHA необходимо, но не достаточно. Cross-SHA reuse (evidence с
другого SHA) в этот контракт не входит — отдельное будущее улучшение.

#### Scenario: Чужой SHA не подтверждает сценарий
- **WHEN** `implementation_sha` evidence не равен candidate-SHA
- **THEN** сценарий не `passed`, требуется прогон на candidate-SHA

#### Scenario: Изменилась проверочная команда
- **WHEN** `verify: context`/`command` разошлись с evidence
- **THEN** evidence не принимается, даже если SHA совпадает

#### Scenario: Совпадение SHA недостаточно
- **WHEN** `implementation_sha == candidate_sha`, но `scenario_fingerprint` или context разошлись
- **THEN** evidence не принимается

#### Scenario: Отозванное или устаревшее evidence
- **WHEN** evidence `stale` или отозвано
- **THEN** оно не даёт `passed`

#### Scenario: Доверенное evidence на точном SHA
- **WHEN** `implementation_sha == candidate_sha`, identity/fingerprint/context совпадают, provenance доверенная, результат успешен
- **THEN** сценарий `passed`

### Requirement: Снятие обязательства авторизуется содержательно и трассируется
<!-- id: REQ-CAG-006 -->
Удаление или понижение принятого обязательного сценария MUST происходить только через существующее
human approval, относящееся к конкретным согласуемым фактам: согласующий MUST видеть точный набор
removed/downgraded обязательств, rationale и привязку к pinned candidate-снимку, а одобрение MUST
относиться к этому набору и pinned-координатам. Обычное одобрение MR, не связанное с этими фактами,
недостаточно. Факт фиксируется provenance (`required_scenario_removed`/`downgraded`: автор, причина,
candidate-SHA, `canonical_scenario_id`, ссылка на MR). Отдельного owner-override нет.

#### Scenario: Удаление без содержательного одобрения держит обязательство
- **WHEN** candidate удаляет принятый обязательный сценарий без одобрения его набора фактов
- **THEN** сценарий остаётся обязательным

#### Scenario: Обычное одобрение MR недостаточно
- **WHEN** MR одобрен, но согласующий не видел и не одобрил конкретный набор removed/downgraded
- **THEN** снятие обязательства не засчитывается

#### Scenario: Содержательное одобрение трассируется
- **WHEN** набор removed/downgraded одобрен при фиксированных pinned-координатах
- **THEN** запись provenance содержит набор, rationale, candidate-SHA и ссылку на MR

#### Scenario: Отдельного owner-override не существует
- **WHEN** снятие обязательства вне одобренного набора фактов
- **THEN** платформа отклоняет

### Requirement: Гейт закрывается при неопределённом candidate
<!-- id: REQ-CAG-007 -->
MUST быть fail-closed (явный блокер, не молчаливый проход) когда: candidate-дерево не читается или
не парсится; `slug`/линия не разрешаются; source→baseline-привязка неоднозначна; baseline не
разрешается (REQ-CAG-002); ссылки на снимки несовместны/устарели; pinned-координаты сменились во
время оценки.

#### Scenario: Candidate-дерево не парсится
- **WHEN** дельта change в source head-SHA не читается или не проходит `parse_changes_tree`
- **THEN** гейт fail-closed и называет файл/причину

#### Scenario: Неоднозначная привязка source→baseline
- **WHEN** одному MR+slug соответствует несколько снимков/`repository_change`
- **THEN** гейт fail-closed и не выбирает ни один молча

### Requirement: Прочие гейты не ослабляются, этапы разделены отдельными срезами
<!-- id: REQ-CAG-008 -->
Candidate-aware оценка MUST NOT ослаблять `architecture/conformance`, структурный `spec/traceability`,
`agent/validate`, approvals, linked tasks, branch protection и merge policy. Обязательные
acceptance-сценарии capability MUST вводиться отдельным follow-on change (Stage B) только после
принятия и развёртывания Stage A; Stage A свои сценарии объявляет без `acceptance: required`.

#### Scenario: Несвязанные гейты остаются обязательными
- **WHEN** candidate-aware дал `passed`, но `agent/validate` упал
- **THEN** merge остаётся заблокированным

#### Scenario: Stage A не вводит обязательных сценариев capability
- **WHEN** Stage A не развёрнут, а дельта объявляет обязательный сценарий capability
- **THEN** такой сценарий не объявляется до Stage B

#### Scenario: Stage B — отдельный срез после Stage A
- **WHEN** Stage A принят и развёрнут
- **THEN** обязательные сценарии вводятся отдельным MR и оцениваются по candidate-SHA развёрнутым гейтом
