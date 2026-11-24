## 1. Штатный межрепозиторный scope

- [x] 1.1 `SubmitProposalParams.repositories`, членство в System и отказ на неизвестный/дублирующийся репозиторий; `scope.yaml` из объявленного списка (`crates/agentgw/src/tools/proposal.rs`).
- [x] 1.2 Scope входит в durable candidate: repair сохраняет его или заменяет вместе с патчами; `SubmitProposalOutput.repositories` и событие provenance несут список.
- [x] 1.3 Проверка при записи идёт по объявленному scope: строка без привязки в change'е с несколькими репозиториями отвергается с номером строки.
- [x] 1.4 Общий `spec::parse_scope_file`/`render_scope_file`; импортёр больше не держит вторую копию парсера.
- [x] 1.5 Amendment слитого change'а без явного `repositories` наследует текущий импортированный scope (иначе молча сужает многопозиционный change); явный список по-прежнему заменяет scope.

## 2. Fence по одобренному scope

- [x] 2.1 Preview и apply читают `scope.yaml` закреплённого коммита и сравнивают состав и порядок с импортированным (`scope_out_of_sync`).
- [x] 2.2 Репозиторий, которого нет в закреплённом scope, не принимается (`repository_outside_approved_scope`), даже если импорт его знает.

## 3. Доказательство

- [x] 3.1 Серверные тесты: multi-repo proposal и его `scope.yaml`; repair чужого репозитория и дубликата; непривязанная строка; scope drift и репозиторий вне одобренного scope — оба блокера до создания задач.
- [x] 3.2 `cargo test -p spec --lib`, `cargo test -p agentgw --lib`, `cargo test -p server proposals_tests::`, `cargo test -p server spec_adoption_preview_tests::` — зелёные; golden MCP перегенерирован.
- [x] 3.3 Тест amendment'а: импортированный scope из двух репозиториев, submit без `repositories` — `scope.yaml` и ответ содержат оба; проверен красным без наследования.
