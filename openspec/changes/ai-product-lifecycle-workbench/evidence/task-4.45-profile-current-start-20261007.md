# 4.45: разрешение и закрепление профиля при Git Discovery Start

База — текущий platform master `c82bff038822a5dd72b5520055443367c73fdb3d`.
Задача `98fec441-b15a-47db-bc16-033a5a1618cb`, Agent Run
`d3fe7eee-0d6a-4050-9df9-d37fe5df7aa3` (Luna), change
`e583272c-eb69-4605-8faf-78b4829ed89a`. Реализация следует принятому D15
(`7caf2466-712e-4d91-a521-44f128f76fd9`).

Новый REST и MCP Git Discovery Start разрешает binding через общий
`DispatchCatalog`: текущие profile/runtime, Explore role/capability,
assignment репозиторию и organization, готовность deployment и controller
dispatch проверяются существующими правилами. Каталог, subtree assignments,
deployment verification hash и readiness используют общий metadata слой,
который также обслуживает controller feed. Execution отдельно сохраняет
resolved profile id/version; definition и Git SHA/hash остаются исходными.
Связанный Explore task получает точный профильный pin в skill tags.

Проверка с настоящей PostgreSQL и REST/MCP маршрутами сначала упала: новый
unversioned Start отвечал `409` с причиной `Discovery profile version must be
resolved before Start`. После реализации focused тест прошёл. Он проверяет
выбор текущей версии `@44`, повтор REST и MCP с тем же ключом после появления
`@45` без смены pin, выбор `@45` для нового MCP ключа, сохранение Git
definition SHA/hash, точный pin в Explore task, успешный Start явного pin и
отказ при неготовой текущей версии без execution/task/outbox.

Прогон `cargo test -p server --bin server agent_catalog -- --nocapture`
завершился `16/16`; после обновления master focused REST/MCP тест прошёл
`1/1`, schema-v1 тест `cargo test -p spec
schema_v1_remains_observation_only_and_rejects_execution_bindings` прошёл
`1/1`. В первом запуске schema-v1 теста обнаружилось, что его fixture
использовал текущий v2 документ; fixture исправлен — из реального документа
удаляются v2 mode и агентская привязка. Команда
`cargo clippy -p metadata -p spec -p agentgw -p server --all-targets -- -D warnings`
прошла; `git diff --check` чист. Дополнительно запущенный старый тест
`product_process_start_is_idempotent_and_keeps_the_published_version` упал до
Start: его fixture использует repository без organization, а importer не
создаёт projection для содержащего agent binding процесса без organization
catalog. Этот тест не проверяет schema v1 и не достигает изменённой ветки Start;
поэтому его результат не засчитывается как проверка v1. У checked-in
`openspec/processes/ai-product-lifecycle.yaml` удалён числовой pin.
TypeScript build не выполнялся: в отдельном worktree нет `web/node_modules`
и доступного `tsc`.

Это доказывает только разрешение и закрепление профиля при Start по 4.45.
Controller-driven выполнение Discovery, typed result, human gate и приёмка
5.1 этим тестом не подтверждаются.
