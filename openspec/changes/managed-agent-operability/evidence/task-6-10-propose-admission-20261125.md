# 6.10 — Propose: допуск роли и диагностический прогон

Дата: 2026-11-25. Task `eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`2809764e-aeef-4cd9-b0f0-35558c195223`. Требование REQ-MAR-010. Это **не**
парная cohort и **не** принятый benchmark: rubric не был зарегистрирован до
model requests. Документ фиксирует причину, по которой Propose не допускался, и
один диагностический прогон после исправления.

## Почему Propose не диспатчился

`build_catalog` (`crates/metadata/src/agent_catalog.rs`) публикует runtime с
ролью `propose` только если deployment входит в `admitted_for_propose` — набор
deployment id, для которых есть свежий `catalog_role_admission(role='propose',
ok)` с hash текущей конфигурации. Runtime-запись
`openai-compatible-coding-worker-coding-qwen-propose` была `enabled`, но
последний propose-admission относился к прежней конфигурации deployment
(2026-11-10); текущая конфигурация его не покрывала. Поэтому в `/agent-catalog`
попадал только Explore runtime, а задача с тегом `propose` получала
`NoEligibleProfile { excluded: ["openai-compatible-explore-worker@61:role_mismatch"] }`.

Смена `profile_version` в runtime-записи (12 → 17, entity version 21) на это не
влияет: `build_catalog` берёт текущую версию профиля из самого профиля, а не из
runtime (`profile_versions` по slug). Это исправление оставлено как приведение
каталога в согласованный вид, но причиной блокировки оно не было.

Допуск восстановлен вызовом
`POST /model-catalog/924e1634-31a1-4631-9d52-36cabf8fbdd9/verify-propose`
(human-токен владельца). Новая запись:
`propose | 45898f454e17170def141ef3bf204a7c05b7d720b9dc2a64338d7dfb29459eac |
2026-11-25 09:49:36`. После неё `/agent-catalog` содержит оба runtime:
`openai-compatible-coding-propose@17` и `openai-compatible-explore-worker@61`.

## Диагностический прогон A

- Session `fc64b1d3-07cc-4d55-9160-b1102bf9da12` (intent, версия **не**
  одобрена человеком: proposal создан, но не может быть принят/слит).
- Task `9c5fd824-8343-a964-a755-557af5d040fd`, Run
  `7e1e43db-3e79-4632-9743-bfeefb63a4b6`.
- Model `deepseek-v4.1-flash-1017`, profile `openai-compatible-coding-propose@17`,
  deployment `924e1634-31a1-4631-9d52-36cabf8fbdd9` version 11.
- Outcome `proposal_created`; MR `69decd8d-c184-45e8-911f-cf00e4455e8e`,
  change `bench-propose-a-20261125`, draft.
- 19 provider requests, 228,709 input, 5,228 output, cache read 207,872, miss
  20,837, cache write 0; active time 167.1 s.
- Provider usage содержит `original`/`normalized` tokens, но ни `credit`, ни
  `currency`, ни `price_source`/`price_version`/`amount_micros`: денежная
  стоимость **unknown**, не 0.
- Никаких failed attempts/retries в этом Run нет; это одна попытка.

Прогон показывает, что роль Propose после допуска работает end-to-end и
создаёт reviewable draft. Он **не** является paired comparison: rubric и
критерии приёмки не были зарегистрированы до первого model request, поэтому
accepted outcome по нему не вычисляется и в матрицу 6.10 он не входит.

## Что осталось для Propose в 6.10

Перед следующей платной парой зарегистрировать в этом файле (или отдельном
протоколе) одинаковое задание, rubric, варианты A/B, pins model/profile/
deployment/image/tool и порядок запуска. Фактор должен быть один и относиться к
механизмам матрицы (tools/retrieval, masking, compaction или cache), а не к
формулировке задания после первого прогона. Обе версии — отдельные
conversation sessions с одинаковым одобренным intent/spec; человек одобряет
версию до запуска. Cohort cost = сумма всех provider units всех попыток /
число accepted outcomes; при accepted=0 не вычисляется. Деньги остаются unknown
без currency/price version.

## Границы

Изменён только каталог (runtime entity version 21) и записи допуска; production
код не менялся. Черновой MR прогона остаётся открытым и не сливается. Расход
этого диагностического прогона не исключается из общего журнала 6.10, но и не
подменяет парную cohort.
