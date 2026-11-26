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

## Состояние на момент коммита

Протокол закоммичен до запросов. Результаты добавляются после обеих рук.
