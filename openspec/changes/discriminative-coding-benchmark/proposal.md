## Почему

Три пары 6.10 (C-context-02…05, advisor A-consult-01) дали 0 принятых у обеих
рук. Разбор показал две системные причины, не связанные с моделью:

- **Область плана уже задачи.** Задача `mar69` говорит про ledger, receipts и
  MCP в целом; модель планирует `crates/metadata/src/agent_run.rs`,
  `crates/model-core/src/receipt.rs`, `apps/model-gateway/...`, а area содержит
  только `crates/model-core/src/` и найденные символы. `check_plan` честно
  отклоняет план как `OutsideScope`, работа не начинается.
- **Оценка сцеплена с reference-решением.** `evaluate.sh` кладёт тесты
  reference merge на результат и требует, например,
  `model_core::provider_usage_receipt`. MR control `bf144ad9` и compiled
  `cf6e76eb` меняют нужную область, но не угадывают внутреннее имя, и получают
  fail на сборке, а не на поведении.

Пока это так, paired cohorts измеряют harness и совпадение имён, а не эффект
tools/masking/compaction/cache/advisor. Это ловушка REQ-MAR-010 «первый
непарный probe выдаётся за benchmark».

## Что меняется

- `agent-coding-iteration`: область правки дополнительно включает `src/`
  каждого workspace-члена, в файлах которого поиск нашёл символы задачи; план
  может войти в любой существующий файл под этими каталогами. Permission path
  scope и grant не расширяются.
- Новая capability `benchmark-validity`: задача входит в paired cohort только
  после precheck — reference-решение проходит оценщик на своей базе, тест
  проверяет обещанное поведение, а не внутренние helper-имена; непригодные
  задачи исключаются с причиной, и это фиксируется до запуска пары.

## Влияние

`crates/agentgw` (сбор области), `crates/agent-controller` (plan-check),
`scripts/bench/delivery-benchmark` (отбор задач и оценка), evidence 6.10.
Вне области: изменение моделей/лимитов, переписывание reference-решений,
masks/compaction/cache как таковые. Слияние MR выполняет человек.
