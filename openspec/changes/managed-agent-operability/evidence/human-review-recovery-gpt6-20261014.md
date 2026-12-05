# Исправление ручного review recovery по принятому R2

Operations task: 89b55d76-2953-464c-bbfd-1203ca415f77. Run: 2728ffc4-8d14-4e0c-a8b4-e63e3c149d33, Codex/GPT-6. Новая verified agent identity и автоматический follow-up retry выполняются последующими срезами.

## Изменение

Shared metadata policy запрещала resolve/dismiss/reopen автору issue независимо от token kind. Human с existing rights теперь проходит эту проверку. Сохранены presenter independence по addressed history, agent blocking-dismiss, state/category/severity guards и обязательная причина dismissal. REST/MCP уже вызывают общий repository method, новые права не выдаются.

UI предлагает dismissal с reason для open и addressed. Ошибка API видна, повтор кнопки доступен; пустая причина/отмена prompt не отправляет запрос.

## Реально исполненный red/green

Изолированная копия .worktrees/review-human-recovery-gpt6-20261014. Baseline red: eb2e9c212da06a54de335581792810104816e1fa. До финальной metadata проверки учтён новый base 3fa4e5e716b964268e25e80b9c6e24121435e846: отличавшиеся agent_run.rs и verify-plw-model-outcome.sh прочитаны MCP на exact SHA, Git blob hashes совпали. Остальные runtime/crate/web/db trees одинаковы, новая документация не используется metadata тестом. Root dirty files не менялись.

- Metadata regression на настоящей disposable PostgreSQL БД: red exit 101, Forbidden("the issue author cannot independently accept, dismiss, or reopen their own review task"). Green: новый тест проходит; вся commit_comment::tests группа на финальном source — 22 passed.
- Сценарий: agent с тем же subject предъявляет addressed; human issue author принимает, reopen/dismiss open/dismiss addressed записываются в history. Agent self-acceptance и blocking dismissal, downgrade при resolve и пустая dismissal reason отвергаются. Существующий тест human presenter self-acceptance остаётся зелёным.
- Browser actual page: red — у open отсутствует Dismiss remark, addressed проходит; green — 2 Chromium tests passed. Проверены reason trim, cancel/blank без POST, 503/видимая ошибка/retry, dismissal/reopen. API transport fixtures используются только для UI; это не live REST/MCP authorization proof.
- cargo test --offline --locked -p metadata commit_comment::tests: exit 0, 22 passed, 334 filtered out.
- cargo clippy --offline --locked -p metadata --lib -- -D warnings: exit 0.
- node node_modules/typescript/bin/tsc -b: exit 0; git diff --check: exit 0.
- После последних comment/format edits повторены metadata и browser regression; затем после обновления base повторены metadata group и clippy.

Browser использовал отдельный Vite на localhost:5182 через temporary playwright.review-local.config.ts. Shared runtime не запускался/не останавливался/не перезапускался. Temporary config не входит в MR; committed test запускается обычным Playwright config.

## Артефакт и пределы

Тестируемые blob IDs:
- crates/metadata/src/commit_comment.rs: 6a22dc8ad402bfa49f33833476c2565da0b7f6d5
- web/src/pages/MergeRequestDetailPage.tsx: 14af9ec86dc955befbd07631a7bfa577af3784b4
- web/e2e/review_recovery.spec.ts: 7767b66976f3a7b3f30ae9a2f06be336bfccb77e

MCP commit readback/Git tree сверяются с этими файлами. Полный agent/validate task graph и live managed-agent follow-up здесь не заявлены пройденными; green UI не является полной приёмкой managed-agent-operability. Own MR агент не сливает.
