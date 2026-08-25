# Тест-план для `architecture-model-plan.md`

Взгляд тестировщика. Часть A — места, где план **нельзя проверить как написан**: требование
есть, а однозначного «прошло/не прошло» из него не выводится. Часть B — тест-кейсы по фазам
в дисциплине проекта (`IMPLEMENTATION_PRINCIPLES.md` §4: реальная инфраструктура, никаких
моков; имя теста — предложение, описывающее поведение; guard проверяется его умышленной
поломкой).

---

## A. Что нельзя было протестировать как написано — и чем закрыто

Восемь мест. Первые три блокировали написание тестов вообще: по ним не было ожидаемого
результата, который можно записать в `assert`. **Все восемь закрыты 2026-08-25**, решения
занесены в план как 8.17–8.20 плюс блок мелких правил; ниже каждое место оставлено вместе
с тем, чем оно разрешилось, — чтобы разработчик видел, откуда взялось требование.

### A1 — БЛОКЕР. Как строка в конфиге превращается в ребро L2

Решение 8.7 говорит: «`LEDGER_URL` в конфиге Billing = ребро Billing → Ledger». Но по чему
именно платформа понимает, что `LEDGER_URL` указывает на элемент `Ledger`?

Возможные правила, дающие **разные** результаты на одних данных:
- по имени переменной (`LEDGER_URL` → элемент с именем `Ledger`) — ломается на `DB_URL`,
  `AUTH_ENDPOINT`, `PAYMENTS_SVC_ADDR`;
- по значению — сопоставить хост из URL с `deployment_unit` целевого элемента на том же
  стенде; надёжнее, но требует, чтобы у цели был свой `deployment_unit`;
- по явному объявлению в `architecture.yaml` (`depends_on: [ledger]`, а конфиг только
  подтверждает).

**Решено (8.17): по адресу из `deployment_unit`.** Хост/порт из URL сопоставляется с
`deployment_unit.address` целевого элемента на том же стенде. Следствие для схемы —
в `deployment_unit` добавлено поле `address`; следствие для тестов — фикстура обязана
задавать адрес цели, иначе связь не найдётся и тест будет зелёным по неверной причине.

### A2 — БЛОКЕР. Пересечение масок: какому элементу принадлежит файл

`arch_binding.path_glob` ничем не ограничен, и два элемента могут заявить пересекающиеся
маски (`src/**` и `src/billing/**`). Кому принадлежит `src/billing/charge.rs`?

От ответа зависит **каждая** находка L3: «незадекларированная связь» вычисляется через
«файл → элемент». В `branch_protection` для похожей задачи уже есть правило «побеждает
самый длинный шаблон» — но здесь оно не объявлено, и молча предполагать его нельзя.

**Решено (8.18): побеждает самая длинная маска** — тот же принцип, что в
`branch_protection::matching_rule`. Пересечение допустимо, валидация его не отбивает:
иерархия компонентов в C4 естественна, и «крупный компонент плюс выделенный подкомпонент» —
рабочий сценарий, а не ошибка.

### A3 — БЛОКЕР. Против какой версии сверяется MR

Решение 8.9 — триггер на push в любой привязанный репозиторий. Для ветки MR это значит:
- код брать из ветки MR — очевидно;
- а `architecture.yaml` брать откуда? Из ветки по умолчанию или из ветки MR?

Случай, который решает всё: MR **одновременно** переносит код и правит модель под этот
перенос. Если модель читается из ветки по умолчанию, такой MR всегда красный, хотя он
корректен. Если из ветки MR — автор может «починить» дрейф, подогнав модель, и проверка
перестаёт что-либо значить.

**Решено (8.19): модель берётся из ветки MR.** Иначе любой корректный рефакторинг всегда
красный, пока модель не слита отдельным MR, — два MR вместо одного. Риск «подогнать модель
под код» закрывается тем, что правка `architecture.yaml` видна в дифе и проходит обычное
ревью. Сквозной сценарий (часть C, шаг 7) проверяет именно этот случай.

### A4. Что считается связью на L3

«Код ходит туда, чего в модели нет». Одна ссылка на один символ — уже связь? Порог не был
задан. И не было сказано обязательное: ссылки внутри одного элемента ребром не являются —
без этого правила любой компонент из двух файлов даёт ложную находку на самого себя.

**Решено:** любая ссылка — ребро, порога нет; ссылки внутри одного элемента ребром
не являются. Тест 3-L3-4 закрывает вторую половину.

### A5. Пересечение находок «бесхозный путь» и «незадекларированная связь»

Файл `X` не покрыт ни одним элементом, и на него ссылается файл из элемента `A`. Одна
находка или две? Дублирование находок на одном факте — классический источник шума.

**Решено:** одна находка на один факт. Ссылка на непокрытый файл — это «бесхозный путь»,
отдельной «связи в никуда» она не порождает. Тест 3-L3-7.

### A6. Какой `conclusion` у check-run, когда индекса нет

`CheckConclusion` — перечисление с фиксированным набором (`Success`, `Failure`, `Neutral`,
`Cancelled`, `TimedOut`, `ActionRequired`, `Stale`), и от выбора зависит, что увидит merge
gate при включённой блокировке.

**Решено (8.20): `neutral` всегда, merge не блокируется** — даже когда блокировка включена.
Ненастроенный CI не должен наказывать автора MR. Текст check-run при этом обязан прямо
говорить «проверка не проводилась». Тесты 3-L3-6 и 3-C7.

### A7. Первый импорт сразу невалиден

Решение 8.15 — «оставить прошлую валидную проекцию». А если валидной не было ни разу?

**Решено:** это отдельное состояние «модель заявлена, но ни разу не разобрана» — вместо
диаграммы показывается ошибка разбора, а не пустой холст. Тест 1a-I7.

### A8. Видимость: связь между доступным и недоступным элементом

Решение 8.10 закрывает элемент, но не связь и не находку по ней.

**Решено:** ребро рисуется (8.10 закрывает ссылку, а не форму архитектуры), но находки
по недоступному элементу не показываются — иначе через текст находки утечёт путь из
чужого репозитория. Тест 3-C8.

---

## B. Тест-кейсы по фазам

Уровни: **U** — чистая функция, без инфраструктуры; **I** — интеграционный с реальными
Postgres/git/Kafka; **E** — сквозной через реальный HTTP или реальный `git push`.

### Фаза 1a — формат, импорт, рендер

#### Парсер `architecture.yaml` (U)

| ID | Тест | Проверяет |
|---|---|---|
| 1a-P1 | `a_minimal_valid_model_parses_into_its_elements_and_relations` | счастливый путь: элементы, вложенность, связи |
| 1a-P2 | `an_element_referencing_an_unknown_element_in_a_relation_is_rejected` | целостность ссылок внутри файла |
| 1a-P3 | `two_elements_with_the_same_name_are_rejected` | имя — идентификатор для связей, дубль ломает их разрешение |
| 1a-P4 | `a_relation_pointing_at_itself_is_rejected` | самопетля бессмысленна и портит граф |
| 1a-P5 | `an_external_system_with_a_binding_is_rejected` | 8.2: у внешнего элемента привязок быть не должно |
| 1a-P6 | `malformed_yaml_is_a_clear_parse_error_with_a_line_number` | 8.15 требует показать ошибку — значит, в ней должна быть позиция |
| 1a-P7 | `an_empty_model_file_parses_to_an_empty_model_not_an_error` | пустой файл — валидное состояние «модели пока нет» |

#### Матчер путей (U) — после выноса из `codeowners.rs` (8.12)

| ID | Тест | Проверяет |
|---|---|---|
| 1a-M1 | `the_extracted_matcher_returns_the_same_results_as_codeowners_own_fixture_suite` | **главный тест выноса**: прогнать существующие фикстуры CODEOWNERS через вынесенную функцию — доказательство, что рефакторинг ничего не изменил |
| 1a-M2 | `a_directory_pattern_matches_every_file_beneath_it` | `src/**` |
| 1a-M3 | `a_pattern_anchored_at_the_root_does_not_match_the_same_name_deeper` | `/src` ≠ `lib/src` |
| 1a-M4 | `a_negation_pattern_excludes_a_previously_matched_path` | если gitignore-семантика включает `!` — иначе тест на отказ от `!` |

#### Импорт на push (I/E)

| ID | Тест | Проверяет |
|---|---|---|
| 1a-I1 | `pushing_a_valid_architecture_yaml_builds_a_projection_with_the_pushed_source_sha` | реальный `git push` → проекция в БД, `source_sha` = sha коммита |
| 1a-I2 | `pushing_a_broken_architecture_yaml_keeps_the_previous_projection_and_records_the_parse_error` | **8.15**, ключевой тест: push проходит (не отбит), проекция прежняя, ошибка сохранена |
| 1a-I3 | `a_repository_with_no_architecture_yaml_produces_no_projection_and_no_error` | отсутствие файла — не ошибка |
| 1a-I4 | `re_pushing_the_same_commit_is_an_idempotent_no_op` | та же дисциплина, что у `commit_index` |
| 1a-I5 | `force_pushing_the_branch_backwards_reimports_from_the_new_tip` | **§9, заметка о немонотонности** — проекция обязана откатиться вместе с веткой |
| 1a-I6 | `a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection` | иначе любая ветка перезаписывает общую модель |
| 1a-I7 | `a_first_ever_import_that_fails_to_parse_leaves_a_declared_but_unparsed_state_not_an_empty_model` | **A7**: отличить «модели нет» от «модель сломана» |
| 1a-I8 | `the_longest_matching_path_glob_wins_when_two_elements_overlap` | **8.18**; зеркало `matching_rule_prefers_the_more_specific_pattern` из `branch_protection` |

#### Рендер и права (E)

| ID | Тест | Проверяет |
|---|---|---|
| 1a-R1 | `an_element_bound_to_a_readable_repo_renders_with_a_working_link_into_the_code` | главная ценность: клик ведёт в код |
| 1a-R2 | `an_element_bound_to_an_unreadable_repo_renders_without_a_link_and_without_the_repo_name` | **8.10**, обе половины: элемент есть, утечки нет |
| 1a-R3 | `a_caller_without_read_on_the_project_gets_403_for_the_model` | базовая авторизация |

---

### Фаза 1b — запись из UI

| ID | Тест | Проверяет |
|---|---|---|
| 1b-W1 | `saving_from_the_ui_opens_a_real_mr_against_a_new_branch_never_committing_to_the_default_branch` | **8.6**: запись идёт через MR, а не мимо |
| 1b-W2 | `the_opened_mr_is_subject_to_the_repos_own_branch_protection_like_any_other` | смысл выбора «обычное ревью» — правила те же |
| 1b-W3 | `saving_against_a_stale_source_sha_is_a_conflict_not_a_silent_overwrite` | **§2.1 CAS**, главный тест фазы |
| 1b-W4 | `two_concurrent_ui_saves_from_the_same_source_sha_leave_exactly_one_mr` | гонка двух редакторов |
| 1b-W5 | `the_new_rest_write_route_rejects_an_unauthenticated_request_with_401` | попадает в сweep `GATED_ROUTES` — 400 от экстрактора вместо 401 уже ловили на `task-references` |
| 1b-W6 | `a_caller_with_read_but_not_write_cannot_save_the_model` | правка модели — запись, а не чтение |

---

### Фаза 2 — стенды, деплоймент, разбор инвентаря

| ID | Тест | Проверяет |
|---|---|---|
| 2-E1 | `a_deployment_unit_round_trips_per_environment_independently` | один элемент на двух стендах — две независимые строки |
| 2-E2 | `reading_the_version_from_a_real_inventory_file_sets_version_source_inventory` | **8.4**, первая половина |
| 2-E3 | `a_cd_report_overwrites_the_inventory_version_and_flips_version_source_to_cd` | **8.4**, вторая половина |
| 2-E4 | `an_inventory_version_that_disagrees_with_the_cd_report_surfaces_as_a_finding` | находка «конфиг против факта» — доказательство, что расхождение не теряется |
| 2-E5 | `an_inventory_file_that_disappeared_from_the_repo_does_not_silently_keep_the_last_known_version` | иначе стенд показывает версию, которой больше нигде нет |
| 2-E6 | `an_unparseable_inventory_leaves_the_previous_deployment_units_and_records_the_error` | та же дисциплина, что 1a-I2 |

---

### Фаза 3 — сверка

#### L3 по SCIP (I)

| ID | Тест | Проверяет |
|---|---|---|
| 3-L3-1 | `a_reference_between_two_components_declared_as_a_relation_produces_no_finding` | зелёный случай |
| 3-L3-2 | `a_reference_between_two_components_with_no_declared_relation_is_an_undeclared_relation_finding` | **основная находка** |
| 3-L3-3 | `a_declared_relation_with_no_reference_left_in_code_is_a_dead_relation_finding` | вторая основная |
| 3-L3-4 | `references_between_files_of_the_same_component_never_produce_a_finding` | **A4**: иначе ложные срабатывания на каждом компоненте |
| 3-L3-5 | `a_component_whose_path_glob_matches_nothing_is_an_orphaned_element_finding` | находка, добавленная по итогам разбора |
| 3-L3-6 | `a_repository_with_no_scip_index_reports_index_missing_not_an_empty_finding_list` | **A6/8.20**, критично: пустой результат читается как «нарушений нет» |
| 3-L3-7 | `a_reference_to_an_uncovered_file_produces_only_an_orphaned_path_finding_not_a_second_relation_finding` | **A5**: одна находка на факт, без размножения шума |
| 3-L3-8 | `a_file_matched_by_two_overlapping_elements_is_attributed_only_to_the_longer_glob` | **8.18** на уровне сверки, а не только парсера |

#### L2 по инвентарю (I)

| ID | Тест | Проверяет |
|---|---|---|
Все кейсы ниже опираются на **8.17** — сопоставление по `deployment_unit.address`.
В каждой фикстуре у целевого элемента обязан быть задан `address` на том же стенде,
иначе связь не найдётся и тест окажется зелёным по неверной причине.

| ID | Тест | Проверяет |
|---|---|---|
| 3-L2-1 | `a_config_url_matching_a_targets_address_on_the_same_environment_resolves_to_that_element` | **ядро 8.17**: адрес → элемент |
| 3-L2-2 | `a_resolved_l2_edge_that_is_declared_in_the_model_produces_no_finding` | зелёный случай |
| 3-L2-3 | `a_resolved_l2_edge_with_no_declared_relation_is_an_undeclared_relation_finding` | основная находка L2 |
| 3-L2-4 | `a_config_url_matching_no_known_address_is_ignored_rather_than_guessed_at` | внешние адреса (СУБД, чужой SaaS) не должны порождать мусорные находки |
| 3-L2-5 | `an_address_that_matches_a_target_on_a_different_environment_does_not_resolve` | prod-конфиг не должен ссылаться на stage-адрес; изоляция стендов |
| 3-L2-6 | `an_l2_finding_names_the_environment_it_was_found_on` | ценность L2 — точность до стенда; без имени стенда находка бесполезна |
| 3-L2-7 | `an_l2_check_runs_even_when_no_scip_index_exists` | два механизма независимы (§4) |

#### Публикация и merge gate (E)

| ID | Тест | Проверяет |
|---|---|---|
| 3-C1 | `findings_are_published_as_a_check_run_named_architecture_conformance_with_conclusion_neutral` | **8.3**, умолчание |
| 3-C2 | `with_blocking_enabled_a_finding_turns_the_check_run_into_a_failure_and_the_merge_gate_refuses` | сквозной: находка реально останавливает merge |
| 3-C3 | `with_blocking_disabled_the_same_finding_leaves_the_merge_allowed` | доказательство, что умолчание безопасно |
| 3-C4 | `a_push_to_a_branch_with_an_open_mr_puts_the_finding_on_that_mrs_own_head_commit` | **8.9**: находка приходит до слияния, а не после |
| 3-C5 | `an_mr_that_moves_code_and_updates_the_model_together_is_green` | **8.19**, главный тест решения: модель читается из ветки MR |
| 3-C6 | `an_mr_that_moves_code_without_updating_the_model_is_a_finding_even_though_the_default_branch_model_still_matches_the_old_layout` | обратная половина 8.19 — иначе тест выше зелёный по неверной причине |
| 3-C7 | `a_repo_without_a_scip_index_stays_neutral_and_mergeable_even_with_blocking_enabled` | **8.20**: ненастроенный CI не наказывает автора |
| 3-C8 | `a_finding_on_an_element_the_caller_cannot_read_is_omitted_from_the_response` | **A8**: путь из чужого репозитория не течёт через текст находки |
| 3-C9 | `the_scheduled_sweep_and_the_push_trigger_do_not_double_publish_for_the_same_sha` | два триггера на один sha — один check-run |
| 3-C10 | `three_concurrent_nodes_run_the_conformance_job_exactly_once_per_tick` | аренда: копия теста `three_concurrent_scheduler_replicas_sync_a_mirror_exactly_once_per_tick` |

#### Приём SCIP из CI (E)

| ID | Тест | Проверяет |
|---|---|---|
| 3-S1 | `a_ci_caller_with_a_write_pat_can_upload_a_gzipped_scip_index_and_it_becomes_queryable` | **8.16**, счастливый путь |
| 3-S2 | `an_index_over_the_body_limit_is_rejected_with_413_not_a_truncated_index` | молча обрезанный индекс хуже отсутствующего |
| 3-S3 | `uploading_an_index_for_a_repo_the_caller_cannot_write_is_403` | тот же контроль, что у check-run |
| 3-S4 | `a_corrupt_protobuf_payload_is_a_400_and_leaves_the_previous_index_intact` | не потерять рабочий индекс из-за плохой загрузки |
| 3-S5 | `re_uploading_the_same_commit_replaces_the_index_atomically` | `index_scip_bytes` уже обещает delete-then-insert в транзакции |

---

### Фаза 4 — плагины диалектов

| ID | Тест | Проверяет |
|---|---|---|
| 4-P1 | `a_wasm_adapter_turns_a_real_vendor_inventory_into_the_same_normalized_json_the_builtin_parser_produces` | **главный тест фазы**: сменный парсер даёт тот же результат на тех же данных |
| 4-P2 | `an_adapter_that_loops_forever_is_stopped_by_the_fuel_limit_and_does_not_hang_the_conformance_job` | лимит CPU — уже есть в `WasmHost`, здесь проверяется на этом сценарии |
| 4-P3 | `an_adapter_that_allocates_without_bound_traps_instead_of_taking_down_the_process` | лимит памяти |
| 4-P4 | `an_adapter_declaring_any_host_import_fails_to_load` | **свойство изоляции из §3** — то, ради чего граница проведена именно так |
| 4-P5 | `an_adapter_returning_malformed_json_is_an_error_attributed_to_the_adapter_not_a_platform_500` | ошибка стороннего кода не должна выглядеть как поломка платформы |

---

## C. Сквозной приёмочный сценарий

Один сценарий, который стоит держать в `demo/` рядом с остальными и прогонять руками —
он проверяет цепочку целиком, а не куски.

1. Создать проект и два репозитория, привязать их.
2. Положить `architecture.yaml`: `Billing` → `Ledger`, привязки по маскам путей.
3. Убедиться, что диаграмма нарисовалась и клик по `Billing` ведёт в код.
4. Загрузить SCIP-индекс, запустить сверку — **находок нет**.
5. Добавить в `Billing` ссылку на код `Ledger`, не объявленную в модели → сверка даёт
   «незадекларированная связь», check-run `neutral`, merge разрешён.
6. Включить блокировку → тот же MR больше не сливается.
7. Объявить связь в `architecture.yaml` в том же MR → сверка зелёная, merge проходит.

Шаг 7 — тот самый случай из **A3**, закрытый решением 8.19: модель читается из ветки MR,
поэтому согласованная правка «код + модель в одном MR» проходит. На уровне автотестов это
пара 3-C5 / 3-C6 — их надо держать вместе, иначе первый зеленеет по неверной причине.

## D. Тест-кейсы на безопасность

Покрывают §10 плана. Каждый — негативный: доказывает, что атака **не** проходит.
Требования 10.1–10.3 блокируют выпуск своих фаз, их кейсы обязательны.

### Секреты инвентаря (10.1) — фаза 2

| ID | Тест | Проверяет |
|---|---|---|
| S-1 | `credentials_in_a_connection_string_are_stripped_before_the_address_is_stored` | `postgres://svc:pass@db:5432` → в БД только `postgres://db:5432` |
| S-2 | `a_finding_never_quotes_a_raw_config_value` | находка называет ключ и хост, но не значение |
| S-3 | `raw_inventory_content_is_never_persisted_only_normalized_fields_and_a_digest` | проверка прямым запросом к БД, как `db_inspection_a_pat_is_stored_only_as_an_argon2_hash` |
| S-4 | `a_query_string_in_a_service_url_is_dropped_before_storage` | токены часто живут в `?api_key=` |

### Распаковка (10.2) — фаза 3

| ID | Тест | Проверяет |
|---|---|---|
| S-5 | `a_gzip_bomb_is_rejected_by_the_uncompressed_size_limit_without_exhausting_memory` | **ключевой**: настоящая бомба, RSS процесса не растёт |
| S-6 | `decompression_stops_at_the_limit_rather_than_completing_and_then_checking` | лимит потоковый, а не постфактум |
| S-7 | `an_anomalous_compression_ratio_is_refused` | второй рубеж |

### Диаграмма (10.3, 10.4) — фаза 1a

| ID | Тест | Проверяет |
|---|---|---|
| S-8 | `an_element_name_containing_mermaid_syntax_does_not_alter_the_graph_structure` | имя `A"] --> Evil["` не добавляет рёбер |
| S-9 | `element_names_never_appear_as_node_identifiers_in_the_generated_diagram_source` | 10.4: только синтетические id |
| S-10 | `a_binding_value_can_never_become_the_href_of_a_rendered_link` | 10.3: href строит платформа |
| S-11 | `a_javascript_scheme_in_any_model_field_is_not_rendered_as_a_link` | классический XSS-вектор |
| S-12 | `the_renderer_still_initializes_mermaid_with_security_level_strict` | guard: тест падает, если кто-то ослабит настройку ради кликов |

### Целостность сверки (10.5, 10.6) — фаза 3

| ID | Тест | Проверяет |
|---|---|---|
| S-13 | `a_check_run_states_that_the_model_was_modified_in_this_mr_even_when_there_are_no_findings` | 10.5: факт правки виден всегда |
| S-14 | `an_uploaded_index_records_its_uploader_subject_and_token_kind` | 10.6: происхождение зафиксировано |
| S-15 | `an_index_for_a_sha_that_does_not_exist_in_the_repo_is_rejected` | 10.6 |

### Разбор модели (10.7, 10.9) — фаза 1a

| ID | Тест | Проверяет |
|---|---|---|
| S-16 | `a_yaml_anchor_expansion_bomb_is_refused_without_exhausting_memory` | «billion laughs» |
| S-17 | `a_deeply_nested_document_is_refused_rather_than_overflowing_the_stack` | глубина |
| S-18 | `an_oversized_model_file_is_refused_before_parsing_begins` | размер проверяется до разбора |
| S-19 | `a_model_exceeding_the_element_or_binding_limit_is_refused_and_keeps_the_previous_projection` | связь 10.9 с веткой 8.15 |

### Прочее

| ID | Тест | Проверяет |
|---|---|---|
| S-20 | `a_burst_of_pushes_to_bound_repos_coalesces_into_a_single_conformance_run` | 10.8, амплификация |
| S-21 | `locate_component_omits_addresses_and_versions_for_repos_the_caller_cannot_read` | 10.10, MCP не обходит 8.10 |
| S-26 | `the_shape_of_the_architecture_is_visible_with_project_read_alone` | §2.2, уровень 1 |
| S-27 | `binding_details_require_read_on_that_specific_repository` | §2.2, уровень 2 |
| S-28 | `a_deployment_address_requires_read_on_at_least_one_repository_bound_to_the_element` | §2.2, уровень 3 — правило новое, механизм старый |
| S-29 | `the_ui_the_rest_route_and_locate_component_apply_the_same_visibility_rule` | §2.2: разъезд здесь делает MCP обходным путём |
| S-30 | `address_normalization_is_applied_to_the_config_side_before_comparison_not_only_before_storage` | **§11.1**: без этого L2-сверка молча перестаёт находить связи |
| S-22 | `a_branch_name_with_path_traversal_or_control_characters_is_refused` | 10.11 |
| S-23 | `a_reader_cannot_cause_a_write_through_the_ui_editor` | 10.11, без повышения привилегий |
| S-24 | `a_plugin_that_copies_a_secret_from_the_inventory_into_an_element_name_has_it_stripped_like_any_other_output` | 10.12 — вывод плагина недоверенный |
| S-25 | `an_absolute_path_or_dot_dot_in_an_uploaded_index_is_refused` | 10.14 |

**Про S-13 отдельно.** Он проверяет то, что было отклонено как UX-опция при выборе 8.19,
но вернулось требованием безопасности (10.5). Формулировка «даже когда находок нет»
в имени теста не случайна: соблазн показывать пометку только рядом с находками велик,
а именно чистый MR с правкой модели и есть интересный случай.

---

## E. Что проверять руками, а не автотестом

Четыре вещи, где автотест либо невозможен, либо докажет не то:

1. **Читаемость диаграммы на реальном проекте.** Тест проверит, что flowchart
   отрисовался; он не заметит, что на двадцати элементах граф превратился в кашу.
   Смотреть глазами на настоящей модели, а не на фикстуре из трёх коробок.
2. **Формулировки находок.** «Незадекларированная связь Billing → Ledger» должна быть
   понятна тому, кто модель не писал. Проверяется только чтением, и лучше — чужими глазами.
3. **Первый прогон на существующей кодовой базе.** Решение 8.3 (`neutral` по умолчанию)
   принято ровно из-за ожидания сотен находок. Стоит один раз посмотреть, сколько их
   реально и не состоят ли они на 90% из одного повторяющегося ложного паттерна — это
   поменяет приоритет доработок сильнее любого юнит-теста.
4. **Прогон на настоящем инвентаре с настоящими секретами.** Требование 10.1 закрывает
   известные формы — userinfo в URL, query-строка. Реальные конфиги содержат креденшелы
   и в других местах: соседним ключом, в base64, внутри строки подключения нестандартного
   формата. Один просмотр того, что фактически осело в `deployment_unit` и в тексте
   находок после прогона на боевом инвентаре, найдёт то, чего негативные тесты не ищут,
   потому что не знают, что искать.
