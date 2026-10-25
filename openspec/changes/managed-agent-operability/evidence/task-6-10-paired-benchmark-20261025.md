# 6.10 — протокол парных измерений и журнал выполнения

Дата регистрации: 2026-10-25. Task `eba3b05c-fb03-4af3-be09-36ee2d2e4898`, управляющий Run `8e4276e7-0877-4327-b453-786b27f150c3`. Требование REQ-MAR-010, решение D5. Этот документ регистрируется до новых model requests; он не является завершённой приёмкой.

## Закрепление и границы

Исходники всех ответов: `c68680c551e0c4b71cb69af9277f0e60548119b6`, подтверждённый чтением master через MCP. Модель: `deepseek-v4-flash`; сам управляющий Run использует `gpt-6.1-sol` и не входит в модельную когорту.

Снимок list_agent_profiles: Explore latest v59, runtime profile_version 48, enabled=true; Propose latest v15, runtime profile_version 12, enabled=true; Coding latest/runtime v64, enabled=false. Image alias всех трёх — wrk-1. Alias не является digest. Фактические profile/deployment/image/tool pins берутся из Run, Job и actual request; до подтверждения равенства pins пара считается кандидатом. Несовпавшие попытки остаются в журнале расходов, но не служат причинным сравнением. Состояние coding задано пользователем; shared runtime не меняется.

## Матрица обязательной приёмки

Для каждой роли coding/explore/propose/advisor нужны одинаковые задания в двух вариантах каждого механизма. Страты: обычная выполнимая задача; задача с заранее отсутствующим обязательным источником (корректный отказ оценивается отдельно от принятого результата); длинная задача с проверкой удержания ранних ограничений; отложенная held-out задача, не использованная при настройке. Предыдущие опубликованные probes не являются held-out.

Варианты исполняются последовательно, без параллельных validation. Для каждого задания фиксируются текст, rubric, источник SHA, контрольные ответы, порядок A/B и все pins до запуска. Меняется один фактор:
- tools: стратегия поиска против точного pinned range; это сравнение стратегии использования существующих tools, не tool schema;
- masking: выключено против явно закреплённого окна, остальные параметры совпадают;
- compaction: принятые отметки 400000/300000 против заранее объявленного контрольного бюджета; нужен actual POST, пересекающий порог;
- cache: одинаковые canonical messages/tools/tool_choice, затем изменённый prefix; cold/warm различаются по provider counters, а не порядку вызовов. Без управления cache нельзя объявить первый запрос cold. Unsupported/unknown и потеря полей proxy показываются отдельно, без подмены fixture живым endpoint.

Сравнение tools не заменяет остальные три сравнения. Advisor проверяется через настоящий stage consultation с receipts, а не через Explore с ролью в prompt. Propose запускается только через proposal request. Coding требует включения runtime пользователем; создание read-only coding task не заменяет coding acceptance. Контрольные конфигурации deployment/image требуют отдельного изолированного исполнения; общие настройки не меняются.

## Первая заранее зарегистрированная пара E-tools-01

Это обычная Explore-задача, не held-out и не длинная. Один запуск A, затем один B, без автоматического повторения неудачных ответов. При инфраструктурной ошибке сначала сохраняются diagnostics и receipts; явный retry добавляется к той же когорте.

Общий вопрос: по D5 целевого design.md назвать формулу стоимости принятого результата, судьбу failed attempts/retries и zero accepted, статус provider credit без currency/price version. Ответ до 8 строк, с точными SHA/path/line citations; только чтение, без предложений изменений.

A: найти раздел через repository search по managed-agent-operability D5, затем прочитать найденный источник на закреплённом SHA.
B: сразу прочитать openspec/changes/managed-agent-operability/design.md, строки 73–98, на том же SHA.

Rubric, зафиксированный до запуска: accepted=1 только если ответ (1) называет сумму reported cost всех запросов когорты / число принятых результатов; (2) включает failed attempts и retries; (3) при zero accepted оставляет метрику неопределённой; (4) credit не объявляет денежной суммой без currency/price version; (5) ссылается на реально прочитанные строки целевого файла и SHA. Иначе accepted=0 с перечислением пропусков. explore_answered не является автоматическим принятием. Completion — наличие опубликованного ответа; grounding — корректность источника; retention для этой короткой задачи не измеряется.

## Учёт

Для каждой попытки сохраняются task/session/Run/request IDs, outcome, actual requests/checks, journal completeness, pins, tool calls, model rounds, latency по timestamps, input/output и original/normalized cache read/write/miss. Неизвестное — null/unknown, не 0. Request key дедуплицирует повтор receipt; разные retry requests учитываются все. Отдельно сохраняются reported provider units, currency, price source/version и отсутствие полей.

Метрика когорты: сумма reported cost всех requests всех попыток / accepted outcomes. Если хотя бы одна стоимость неизвестна — известная сумма только lower bound, полная стоимость unknown. При accepted=0 деление не выполняется. Credit суммируется только в сопоставимых provider units; деньги unknown без валюты и тарифа. Одной пары недостаточно для статистического вывода о defaults или production savings.

## Результаты

Новые model requests ещё не отправлены. Обязательная полная матрица не выполнена; task 6.10 и итоговая 8.1 не завершаются по merge этого документа.

## Уточнение до запуска B

Actual request A показал обязательную системную инструкцию Explore: search first и читать только пути, возвращённые search. Поэтому B «сразу прочитать путь» несовместим с действующим worker contract. B не отправляется в таком виде. До его первого запроса вариант уточнён: сначала semantic_search_files с точным query openspec/changes/managed-agent-operability/design.md D5, затем при наличии целевого hit прочитать строки 73–98 на закреплённом SHA; если hit отсутствует, сообщить об этом без угадывания пути. Rubric неизменён. Это сравнение подсказок retrieval, не доказательство эффекта exact-search tools или defaults. A уже стартовал; результаты A при уточнении не использовались для изменения rubric. Контролируемая пара исходного протокола не состоялась.
