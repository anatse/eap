# 6.4 — первичные live-probes на тестовых профилях

Дата: 2026-10-24. На момент проб master указывал на immutable SHA `7f08df52b9dfaef2276585824724bc450fa7daab`. Explore действительно читал файлы на этом SHA. Другие строки матрицы фиксируют только результат dispatch/Job и не утверждают, что worker прочитал исходники. Тестовые профили выбрали `deepseek-v4-flash`, deployment version 8. MCP-инструмент `list_agent_profiles` в текущем tool registry недоступен; фактическое состояние shared runtime не подтверждено. Это начальный сбор данных, не завершённая приёмка 6.4.

## Матрица и результаты

| Роль / профиль | Задача и Run | Итог | Requests / tokens | Cache | Reported cost |
|---|---|---|---|---|---|
| Explore — `openai-compatible-explore-worker@56` | Task `3fb8be63-db87-4b29-b47a-9a4833045083`; Run `e9d3bff2-fb73-4f48-a47d-30b1e5da0195` | `explore_answered`; один ответ по источникам проверен как точный; без изменений файлов | 12 model requests; 14 tool calls; 91,655 input; 2,062 output; ответ за ~78 s | 78,848 cache-read; 12,807 uncached input; 0 cache-write | 0.93 provider `credit` на один принятый probe; валюта/тариф неизвестны, денежная цена unknown |

На Explore probe инструмент сообщил 22 источника. Журнал показывает повторные перекрывающиеся чтения концов одного design.md, хотя ответы инструмента были неперерезаны; это неэффективность именно этого probe и не production-оценка. Cache hit/read и provider `credit` реально пришли в receipts, а не были выведены из prompt tokens.

| Роль / профиль | Задача и Run | Итог |
|---|---|---|
| Coding — ожидаемый `openai-compatible-coding-worker@64` | Task `ee3c2a7a-c4e1-42da-9ca3-2a955a335f72` | Dispatch role=coding завершился `no_eligible_profile`: исключены только propose@15 и explore@56 как `role_mismatch`; coding-worker@64 отсутствовал среди кандидатов. Run не создан, стоимость/качество не измерялись. Задача оставлена открытой для повторной диспетчеризации после выяснения назначения. |
| Propose — `openai-compatible-coding-propose@15` | Task `7d0e81f6-7add-4426-88cb-0e5aac02571b`; Run `0e9c6d0f-4247-4b93-8764-3d7df58ade50` | Профиль выбран, Job подтверждён, но завершился `worker_start_failed` до первого model request. 0 receipts; ответ/качество отсутствуют. Причина сбоя из доступной диагностики неизвестна; retry не запускался. |

Проба Explore проверяла только автодиспетчеризацию и краткое чтение по источникам. Coding и Propose не дали пригодных результатов. Advisor, парные варианты, strata успешных/неуспешных/длинных и held-out задач, сравнение masking/compaction и cold/warm/changed-prefix/unsupported cache не выполнены. Число кредитов нельзя переводить в деньги без currency и тарифной версии. Результат не устанавливает выигрыш относительно baseline и не завершает 6.4.

## Следующие шаги для завершения

1. Разрешить противоречие coding runtime: текущий org-scoped `list_agent_profiles` показывает coding profile v64 как ready, но `runtime.enabled=false`; предоставленный пользователем экран показывает включённый runtime v25. До подтверждения одного источника истины не считать ни один снимок заменой другому.
2. Разобрать исходные `worker_start_failed` в Propose по диагностике настоящего Job, затем запускать только корректную proposal request — прежние read-only задачи не содержали proposal request.
3. Собрать заранее закреплённые paired cohorts на одинаковых задачах и версиях model/profile/tool; сравнить controls tools/masking/compaction/cache, включая successful/failed/long/held-out и advisor. Учитывать все failed attempts/retries.
4. Для каждого cohort сохранить completion, grounding, retention, calls/rounds, latency, полный receipt-level usage и provider-reported cost либо unknown. При нуле accepted не вычислять стоимость на принятый результат.
5. Task 6.4 остаётся незавершённой до полной paired-матрицы и принятого результата по необходимым ролям/strata; числовой target экономии пока не устанавливать.

## Актуализация после включения coding runtime (2026-10-25)

Текущий master для этой актуализации: `ec189d35bad332c117a19c9ecdd73f7602278cd6`. Новая coding-проба была отправлена на исходнике `002b2c4a62258318507a9c235dcd955051d7f899`, указанном в самой задаче. После настройки runtime MCP `list_agent_profiles` подтвердил профиль `openai-compatible-coding-worker@64` с `declared_ready=true` и runtime `role=coding`, `deployment=deepseek-v4-flash`, `profile_version=64`, `enabled=true`. Dispatch использовал профиль v64 и deployment v8.

| Роль / профиль | Задача и Run | Итог | Requests / tokens | Cache | Reported cost |
|---|---|---|---|---|---|
| Coding — `openai-compatible-coding-worker@64` | Task `e21442c7-efa4-462c-aafc-870813efe89d`; Run `166c5690-1498-4ffc-9751-e0ab3b44243a` | Runtime и Job стартовали; worker ответил верно по исходнику SHA `002b2c4a62258318507a9c235dcd955051d7f899`: фильтр `CatalogKind::Runtime` (строки 13–14), связь по `body["profile_id"] == profile.slug` (строка 15), `enabled` с fallback `false` (строка 22). Run завершился `needs_clarification`, task заблокирован: платформа требует автоматизируемое test evidence, которого read-only probe не объявляет. Результат не принят. | 4 requests; 22,452 input; 482 output; wall time 29.54 s | 15,360 cache-read; 7,092 uncached input; 0 cache-write | 0.38 provider `credit`; currency, price source/version неизвестны. 0 accepted results, поэтому cost per accepted result не вычисляется |

Все четыре provider requests завершились с известными usage receipts; финальный outcome задачи при этом остался failed. Ручное сравнение ответа с тем же исходником подтверждает grounding только для этого probe; оно не заменяет требуемую автоматическую приёмку. Запланированная в первом отчёте read-only coding-проба `ee3c2a7a-c4e1-42da-9ca3-2a955a335f72` отменена после этого отказа, чтобы не повторять тот же неподходящий тип задачи.

Для Propose позже состоялась вторая попытка: Run `c895e97c-25a7-4d95-92cc-edf39296b962`, как и первый Run `0e9c6d0f-4247-4b93-8764-3d7df58ade50`, завершился `worker_start_failed` до model request; receipts отсутствуют. Причина по имеющейся диагностике всё ещё не установлена.

Эта актуализация устраняет только неопределённость dispatch для coding и фиксирует один не принятый probe. Полная 6.4 остаётся незавершённой: нет принятого coding результата, paired controls, advisor и held-out cohorts, длинных/неуспешных strata и проверок cache/masking/compaction на закреплённых вариантах. Числовую экономию по этим данным заявлять нельзя.

## Дополнительная Explore-проба (2026-10-25)

Task `0726ea9e-63a4-48ee-82d2-c28adbd882ee`, Run `84e18b1d-5b36-461b-8b6f-5829c75437c2`; исходный код закреплён на SHA `cafc4029d8e0e272cbb71e05f6c2067aa9da8841`. Запуск: `deepseek-v4-flash`, профиль `openai-compatible-explore-worker@59`, deployment version 8. Run завершился `explore_answered` за 48,6 с: 21 tool call, 79 источников.

Это не принятый результат. Вопрос требовал проследить общий diagnostic projection через REST, MCP и UI. Финальный ответ Run сам оставил wiring REST/MCP и UI непроверенными. Последующая ручная сверка на том же SHA подтвердила общий `task_history::read_page` в REST (`apps/server/src/agent_tasks.rs:1079`) и MCP (`crates/agentgw/src/tools/agent_run.rs:526`); UI вызывает `getTaskHistory` в `web/src/components/TaskHistory.tsx:70` и показывает `next_action` в строке 53. Эта сверка проверяет код, но не исправляет неполноту ответа модели.

В 12/12 model requests есть успешные usage receipts: 80 859 input, 4 678 output, 69 248 cache-read input, 11 611 uncached input, 0 cache-write. Сумма provider-reported cost — 1,20 `credit`; валюта, тариф и версия цены не сообщены. Run дал 0 принятых результатов, поэтому стоимость на один принятый результат не определена; этот расход нельзя исключать из когорты как цену только удачных ответов.

Проба одиночная и не парная: она не измеряет влияние defaults, quality delta, advisor, длинные/неуспешные strata или варианты masking/compaction/cache. Она не даёт оценки production savings и не завершает task 6.4.

## Held-out Explore probe: длинный trace запроса (2026-10-25)

Task `9d81c2c6-4e65-4ee4-a57b-5e70652677cf`, Run `78f43dba-f694-44f7-9d06-1594646d783c`; закреплённый исходник `0ec983e6924970552a904775c0bca7c311f427a1`, профиль `openai-compatible-explore-worker@59`, модель `deepseek-v4-flash`, deployment version 8. Run завершился `explore_no_answer` после 12 раундов и 24 tool calls за 45,2 с; task history не содержит опубликованного ответа.

Сохранённый журнал включает неполный текст модели: общий projection и UI описаны, но автор ответа прямо оставил REST handler body и прямую MCP history tool call не подтверждёнными. Поэтому результат не принят по критерию задачи, несмотря на то что часть источников была прочитана.

12/12 запросов имеют receipts: 100 938 input, 3 834 output, 88 192 cache-read input, 12 746 uncached input, 0 cache-write. Provider сообщил 1,19 `credit`; валюта/тариф/версия цены неизвестны. Принятых результатов — 0, стоимость на принятый результат не определена. Этот расход остаётся в failed cohort.

Это одиночный held-out probe без парного baseline; он не измеряет причинный эффект defaults, quality delta или production savings и не закрывает обязательные роли и strata task 6.4.


## Дополнительные поисковые пробы D5 (2026-10-25)

Обе пробы закрепили source SHA `43a95857e1c4855ebeb0cd8daac6852a20daad26`, использовали `deepseek-v4-flash`, Explore profile `openai-compatible-explore-worker@59` и deployment v8. Это две попытки найти и ответить на один D5-вопрос; вторая уточнила search query после первой ошибки, поэтому это диагностическая последовательность retrieval, а не paired quality control.

| Попытка | Task / Run | Итог и ручной score | Requests / tool calls / latency | Usage и provider cost |
|---|---|---|---|---|
| Общий query | Task `e51e578b-93c1-4159-895d-3995a265dd41` (отменена после пробы); Run `27f4a070-3169-458a-9044-cea20040921d` | Outcome `explore_answered`, но ответ опирался на другие OpenSpec changes и не отвечал по целевому D5; 0 accepted. | 12 requests; 19 tool calls; 42.5 s | 86,182 input; 2,562 output; 76,416 cache-read; 9,766 uncached; 0 cache-write; 0.86 provider `credit` |
| Уточнённый query | Task `79dbb9c2-8d0d-4d2d-b9ab-35bf9070ec57` (отменена после пробы); Run `3eca2052-a082-45ad-bd67-ccbf6982a4b4` | Outcome `explore_answered`; поиск не вернул целевой `design.md`, ответ корректно отделил недоступное от подтверждённого, но не дал требуемую формулу; 0 accepted. | 4 requests; 6 tool calls; 18.8 s | 13,550 input; 1,914 output; 10,240 cache-read; 3,310 uncached; 0 cache-write; 0.40 provider `credit` |

В сумме в этих двух попытках 16/16 provider requests имеют known receipts: 99,732 input, 4,476 output, 86,656 cache-read, 13,076 uncached, 0 cache-write и 1.26 provider `credit`. Accepted results — 0, поэтому cost per accepted result не определена. Это сумма расходов данной retrieval-последовательности; не денежная сумма. У provider usage отсутствуют currency, tariff/price source и price version.

Ручная независимая проверка на том же SHA через MCP подтвердила, что нужные ответы есть в `openspec/changes/managed-agent-operability/design.md`: строка 85 определяет стоимость когорты на accepted results и требует учитывать failed attempts/retries; строка 97 сохраняет provider `credit` как единицы provider. Эти строки не засчитываются как ответ managed Explore worker. В первом Run семантический поиск ранжировал шум из `demo/evidence/**` и материалы других changes выше целевого design; повтор с query, уточнённым по названию change/D5, всё равно не вернул design. Это наблюдение о двух конкретных retrieval-пробах, не оценка recall всего индекса.

Поскольку между попытками менялись формулировка retrieval-инструкции, а не инструментальная/cache/masking конфигурация, они не образуют требуемое paired comparison. Ни успешность вызовов провайдера, ни `explore_answered` сами по себе не означают принятый ответ. Пробы не доказывают runtime quality на production, эффект defaults или денежную экономию.
