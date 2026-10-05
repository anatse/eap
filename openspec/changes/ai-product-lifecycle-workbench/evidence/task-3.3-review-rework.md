# Evidence: task 3.3

Модель Agent Run: Luna по явному выбору пользователя; рекомендация в `tasks.md`
не меняет выбранную модель.

## Focused test

Тест `tests::product_process_delivery_stages_are_shared_by_rest_and_mcp` читает
`openspec/processes/ai-product-lifecycle.yaml`, импортирует документ через
настоящий OpenSpec importer, создаёт execution в PostgreSQL и отправляет
`changes_requested` через существующий REST endpoint MR review.

- Red на базе `2140af3b7fa09dc6fd0e7eebbcbbc822101f3032`: review stage вернул
  `unknown`, ожидалось `waiting`. Это поведенческий отказ до добавления
  синхронизации решений с историей.
- Green после исправления: тот же тест прошёл. Он проверил durable события
  review с автором и ссылками MR/review, отдельное посещение specification,
  запрет resume до новой одобренной Discovery-версии и сохранение истории при
  обновлении canonical review row с `changes_requested` на `approved`.

Команда: `cargo test -p server product_process_delivery_stages_are_shared_by_rest_and_mcp -- --nocapture`.
Использованы `TMPDIR`, Cargo cache, ccache и target внутри worktree.

## Остальные проверки

- Интеграционный тест создал ephemeral PostgreSQL database и применил новый
  Liquibase changeset `0181-product-process-review-history.sql`.
- `npm run build` прошёл: TypeScript и Vite production build успешны.
- Oxlint прошёл для изменённых `RepoChangeViewPage.tsx` и `api.ts`.
- `cargo fmt --all -- --check` не прошёл из-за широких форматирующих отличий
  существующего workspace от установленной версии rustfmt; он предложил
  изменения во множестве незатронутых файлов. Форматтер не запускался с записью.
