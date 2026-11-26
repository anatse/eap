# 6.10 — парная coding-проба C-context-05 (mar69, v1 edit scope)

Регистрация **до** model requests, 2026-11-26. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`ce6ba46c-92a8-45c1-9ebc-3aae616ffaf9`. Требование REQ-MAR-010.

C-context-03 и C-context-04 **aborted**: они шли до того, как plain-задача
получила edit scope (v1 Context Pack его не строил). Здесь тот же дизайн на
исправленном сервере.

## Проверка до платных запросов

После merge `c13f071b9` (v1 edit scope) и рестарта сервера создан plain-таск в
sandbox и получен Context Pack `07a3a015-b45b-4941-88eb-25110870e87f`
**без model requests**. В `authoritative.edit_scope` есть запись:

```
{"path": "crates/model-core/src/", "via": "workspace_member", "found": false, "reason": "area_directory"}
```

Это и есть предусловие пары; она проверяет уже качество рук, а не наличие
области.

## Закрепление

- Repository tools: `b55623ed-10b1-414b-8985-3f8da06df039`, `tool_commit`
  `c13f071b9`.
- Sandbox: `e0c4f045-6f1b-4824-b8c0-2ae12cb0315c`, база
  `0648873efbd2a9a4e2fbbc5f6681031805e492d9` + `.platform` snapshot.
- Задача `mar69` из `sets/v1.task-texts.json`
  (`1dff4681904a60476a73db35c932745edbccc0fe74d1de0a444d42acc0c92b61`);
  reference merge `8339ca89…`; fail-to-pass тест
  `proposals_tests::a_second_invalid_proposal_ends_the_run_as_proposal_invalid_with_no_merge_request_and_no_template`.
- Модель `deepseek-v4.1-flash-1017`.

| Рука | Profile | Deployment | Worker image |
|---|---|---|---|
| compiled | `ab-coding-compiled@5` | `cf810361-…` v17, `context_mode=compiled` | `sha256:f20080e2…` |
| legacy | `ab-coding-legacy@4` | `fc9d5818-…` v7, `context_mode=legacy` | тот же digest |

Единственный заданный фактор — `context_mode`; task text, лимиты, модель,
sandbox base и image у рук одинаковы.

## Порядок

Сначала compiled (маркер `dbm-c05c`), затем legacy (`dbm-c05l`), один слот на
руку. Ручных retries нет, автоматические retry контроллера входят в когорту.

## Rubric до запуска

Accepted=1 для руки только при всех условиях:

1. цепочка терминальна, последняя попытка `completed` и опубликовала commit;
2. `evaluate.sh` на result sha даёт `success`;
3. result sha происходит от базы `0648873e…` и не содержит reference merge;
4. `baseline.py report` не помечает прогон `mixed`; расхождение
   `worker_image_digest` из-за локального alias `a6ee4eba…` того же билда
   фиксируется отдельно с доказательством по Job spec;
5. в диффе результата нет расширения grant/identity policy.

Иначе accepted=0 с перечнем провалов.

## Учёт

Как в C-context-02…04: IDs, pins, requests, rounds, tool calls, latency,
input/output, cache; `total_credit` при неизвестной стоимости — нижняя
граница; при accepted=0 cost per accepted не вычисляется; деньги unknown без
currency/price version.

## Результаты

Обе руки прогнаны после проверки пакета. Ручных retries нет; автоматические
retry контроллера вошли в цепочку.

| Рука | Задача / Runs | Requests / tool calls | Input / output | Cache read | Active latency | Outcome | MR | Accepted |
|---|---|---|---:|---:|---:|---|---|---:|
| compiled | `cbe5ad8a…` / `83d29edc-0117-4158-9cf2-075560cd0728` | 32 / 44 | 1,419,817 / 24,239 | 1,311,744 | 505.8 s | completed, MR `cf6e76eb`; `evaluate.sh` **fail** | `0067f3a7` | 0 |
| legacy, попытка 1 | `76e0ba11…` / `f4e5860e-1dca-42e5-ae8b-237565f82a82` | 32 | 1,673,250 / 60,347 | 1,594,112 | 648.4 s | failed: evidence test red after edit | — | 0 |
| legacy, попытка 2 | то же / `6a1ba3c2-e3d4-42c0-a095-ed52ee996960` | 24 | 829,906 / 14,447 | 767,488 | 304.7 s | failed: `plan_invalid` (`usage.rs`) | — | 0 |
| legacy, попытка 3 | то же / `237b8742-342d-44ea-bfe2-2047b39aba68` | 21 | 882,976 / 22,888 | 817,920 | 361.3 s | failed: `needs_decomposition` | — | 0 |
| Cohort | — | 109 | 4,805,949 / 121,921 | 4,491,264 | 1,820.2 s | 4 failed runs + 1 MR | 1 | **0 из 2** |

**Compiled.** Впервые на `mar69` Run дошёл до MR: `cf6e76eb` меняет
`crates/model-core/src/usage.rs` (+103), `lib.rs`,
`apps/model-gateway/src/accounting.rs`, `apps/agent-controller/src/worker.rs` —
область задачи, без `plan_invalid`. `evaluate.sh` на result sha даёт **fail** не
на тесте, а на сборке reference-теста:
`error[E0425]: cannot find function provider_usage_receipt in crate model_core`.
Тест reference merge ждёт конкретный helper в `model_core`, а модель сделала
нормализацию с другим API. Это ограничение задачи/теста: fail-to-pass тест
сцеплён с внутренним именем reference-решения, поэтому функционально похожий
результат не засчитывается.

**Legacy.** Ни одна из трёх попыток не дала MR. Попытка 1 дошла до правки, но
собственный evidence-тест остался красным; попытка 2 получила `plan_invalid` на
`usage.rs`, хотя в её Context Pack запись `crates/model-core/src/` с
`reason: area_directory` **присутствует** — это флак попытки (контекст/локальная
area), а не провал area-фикса; попытка 3 ушла в декомпозицию.

`baseline.py report`: обе руки `accepted 0/1`, `total_credit 0` при неизвестной
стоимости, `cost_per_accepted: null`, `cost_is_lower_bound: true`. Обе руки
помечены `mixed` по `worker_image_digest`: pin — registry-manifest
`f20080e2…`, pod imageID — локальный alias `a6ee4eba…` того же билда (Job spec
всех Run ссылается на `f20080e2…`). Это representation alias, заявленный в
протоколе; причинного расхождения image нет.

## Вывод

- Area-фикс работает: plain-задача получает `crates/model-core/src/`, compiled
  дошла до MR, `plan_invalid` в основной попытке исчез.
- Зачёт пары — **0 из 2**. Причина больше не в контексте: compiled упёрся в
  API-привязку reference-теста, legacy — в узкую область плана и бюджет
  раундов; это ограничения harness/бенчмарка, а не свойство класса модели.
- Для 6.10 это означает, что `mar69` на `deepseek-v4.1-flash-1017` не даёт
  принятого результата даже при исправном контексте; нужна либо более узкая
  задача, либо тест, проверяющий поведение, а не имя helper'а.
- Отдельно найден дефект: `get_context_pack` отклоняет v1-пакет с массивом
  `edit_scope` (`authoritative entry "edit_scope" is not an object`). На Run это
  не влияет (worker получает пакет из `create_context_pack`), но чтение пакета
  через API/UI сломано; исправляется отдельно (обернуть в объект с provenance и
  научить worker читать обе формы).

## Ограничения

- Одна задача × один повтор на руку; статистики нет.
- Legacy-попытка 2 — единичный `plan_invalid` при наличии area_directory; не
  воспроизводился на compiled и требует отдельного наблюдения.
- Деньги unknown: в receipts нет currency/price version.
