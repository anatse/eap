# План — качество ответов explorer'а

Задача отмечается выполненной по наблюдаемому поведению, не по наличию кода. Каждый
тест сначала наблюдается красным по указанной ловушке.

## 1. Решения

- [x] 1.1 Ратифицировать EAQ1–EAQ3 (Opus → Sonnet; доказательство: решения и отклонённые варианты записаны в design.md; ловушка: способ дать модели прочитать требование выбран молча внутри worker'а).

## 2. Worker

- [x] 2.1 Explore читает требование по ключу: инструмент в списке explore, прочитанное требование — источник под ссылкой `capability/REQ-…` (Sonnet; зависит от 1.1; REQ-EAQ-001; доказательство: `a_found_requirement_is_read_in_full_and_counted_once_as_a_source` — прочитанное требование один раз в источниках и ответ основан на нём; `the_explore_allowlist_reads_requirements_but_still_never_writes` — `get_requirement` разрешён, записи по-прежнему нет).
- [x] 2.2 Один повторный ход для ответа с ключами, которых не возвращали инструменты (Sonnet; зависит от 1.1; REQ-EAQ-002; доказательство: `an_invented_requirement_key_is_sent_back_once_with_what_was_really_found` — выдуманный ключ получает ровно один повторный ход со списком найденного; `a_requirement_that_does_not_exist_points_the_model_at_the_specification_search_but_not_the_trace` — промах не становится источником; `requirement_keys_are_read_from_prose_by_their_form` — распознаются только ключи формы `REQ-…-NNN`).

- [x] 2.3 Подсказки «когда вызывать / когда нет» в карточках инструментов explore, в метаданных инструментов `crates/agentgw` (Sonnet; зависит от 2.1; REQ-EAQ-004; доказательство: `every_explore_tool_says_when_to_call_it_and_when_not_and_the_confusable_ones_differ` — у всех шести есть обе подсказки, поиск требований и поиск символов различаются; `a_hint_names_only_tools_the_registry_has_and_belongs_to_a_registered_tool` — подсказка не называет несуществующий инструмент).
- [x] 2.4 Порядок инструментов explore от общего к узкому, одинаковый для списка и карточек (Sonnet; зависит от 2.3; REQ-EAQ-005; доказательство: `tools_are_offered_general_to_narrow_and_the_cards_follow_the_same_order` — поиск спецификаций раньше поиска символов, карточки в том же порядке; `the_profiles_tool_order_rules_the_tool_list_and_the_cards_and_the_rest_follow` — профиль задаёт свой порядок, остальные идут general-to-narrow).

## 3. Проверка входа

- [x] 3.1 Показать и проверить, что подаётся на вход модели: тест собирает системное сообщение и список инструментов worker'а на карточках, полученных от платформы по MCP (Sonnet; зависит от 2.3 и 2.4; REQ-EAQ-003; доказательство: `the_explore_input_is_the_platform_cards_with_hints_in_the_offered_order` читает реальный запрос worker'а — ровно шесть карточек в порядке списка, у каждой «когда вызывать» и «когда нет», карточки запрошены у платформы тем же MCP-вызовом; `a_skills_profile_puts_cards_for_exactly_the_offered_tools_into_the_system_message` — ни одной карточки инструмента вне списка).
