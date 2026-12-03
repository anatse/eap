# Evidence index — Gate A

Все идентификаторы относятся к прогону 2026-12-03 на стенде EAP. Публичные материалы не содержат
секретов; внутренние URL и токены не приводятся.

| Что | Идентификатор |
|---|---|
| PR #8 | https://github.com/anatse/eap/pull/8, base `b88198cb3e6cf70fd2c2cbb232e9142274410472` |
| Исходный head PR #8 | `6c85c5972fa1c94fb395c9a807d6d531e540c288` |
| Исправление оракула | `8d5a279aabd6dc328eec23118bbea202e8009c3d` |
| Ветка PR | `docs/verified-agent-showcase` |
| Платформа | `79d010a6af2ca869c815554fa55633eb43bfb78c` |
| Validation image | `rust-validation:1.98.1-cargo-cache`, `sha256:c1f0464d2ea1bc8c6273b642dd69b5d38c32de0c844558c7593bbc892fc8f5ed` |
| Rust в image | 1.98.1 |
| Oracle (после фикса) | `demo/acceptance/session_authentication.rs`, sha256 `368ce394884b6a7942ca615c760d73fc7d9ac09e2adfe2ce0431189b68400be9` |
| Baseline candidate | `demo/fixtures/agent-showcase/src/auth/session.rs`, sha256 `91ba548facde5f8d3fd326f382dc5a7a7570e9983d6b3cacd520a4109e50d08f` |
| RED | `logs/gate-a-oracle.log`: `rejects_expired_session` FAILED, `accepts_current_session` ok, exit 101 |
| Положительный контроль | `logs/gate-a-oracle.log`: 2/2 passed, exit 0 |
| `cfg(test)`-подмена | исходный оракул 2/2 passed; исправленный — RED, exit 101 |
| Validation binding | `validation_execution.implementation_sha` + Check Run `(repo, sha, context)`; успешный `58daaeb4` |
| MCP | 224 run'а `opencode` (agent) за 7 дней |
| Managed | 2 пода controller; 17 managed-run'ов за 7 дней |
| Токены | 9 419 из 9 474 usage-событий; денежный cost не заполнен |

Доказательства, которые **не** получены и не должны упоминаться как готовые: живой прогон агентов,
отказ гейта на реальном кандидате, GREEN на результате агента, видео и скриншоты Gate C.
