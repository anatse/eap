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

1. Когда `list_agent_profiles` станет доступен в текущем MCP runtime, проверить org-scoped catalog/assignments и выяснить, почему profile@64 отсутствует в coding dispatch candidates.
2. Разобрать фактическую причину `worker_start_failed` для Propose; повторить только после устранения причины.
3. Собрать заранее закреплённые paired cohorts на тех же task prompts, model/profile/deployment/tool versions; включить failed requests/retries и held-out задания в знаменатель/стоимость по D5.
4. Дополнить этот файл receipt-level totals, quality/grounding/retention, latency и выводами по controls. Сейчас числового target экономии нет.
