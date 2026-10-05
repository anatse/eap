# Доказательства task 3.2

## Область

Отмена execution сохраняется как `cancelling`, пока контроллер не остановит
только Jobs, найденные по `agent_task.product_process_execution_id`. После
терминальности принадлежащих Agent Run сервер переводит execution в
`cancelled`. Результаты, MR и evidence не удаляются.

## Focused red

До реализации команда

```text
TMPDIR=$PWD/.tmp CARGO_HOME=$PWD/.cache/cargo CARGO_TARGET_DIR=$PWD/.target CCACHE_DISABLE=1 CC=/usr/bin/gcc CXX=/usr/bin/g++ cargo test -p server product_process_start_is_idempotent_and_keeps_the_published_version -- --nocapture
```

упала на реальном HTTP-запросе `cancel`: сервер вернул `400`, потому что
контракт принимал только `pause` и `resume`.

## Green

Та же команда после реализации прошла. Тест импортирует фактический
`openspec/processes/ai-product-lifecycle.yaml`, создаёт реальное execution,
связанную task и owned Agent Run, затем проверяет:

- `cancel` отвечает `202` и сохраняет `cancelling`;
- controller work-list содержит только operation key связанной task;
- подтверждение остаётся `202`, пока owned run `running`;
- после `cancelled` у owned run execution становится `cancelled`;
- foreign run той же repository change остаётся `running`.

## Дополнительные проверки

- `cargo test -p agent-controller --lib`: 63 passed.
- `npm run build` в `web`: passed.
- `git diff --check`: passed.
- `cargo fmt --check`: baseline неформатирован во множестве нетронутых файлов;
  команда завершилась `1`, исправления форматирования не вносились вне среза.
