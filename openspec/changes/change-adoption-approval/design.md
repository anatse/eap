## D1. Источник определяет approval gate и pin

Классифицировать change по durable proposal provenance, а не создавать диалог для удобства adoption.

- Для provenance, связанного с внутренней intent-сессией, request proposal требует approval текущих intent/spec SHA до создания или dispatch задачи. Adoption дополнительно проверяет, что MR слит и соответствует той версии, из которой был создан proposal.
- Review amendment сохраняет исходные `approved_commit`, intent SHA и spec SHA. Событие `proposal_updated` связывает изменённую версию proposal с её MR; source pin берётся из merge commit этого MR. Если amendment ссылается на другую пару intent/spec SHA, adoption блокируется.
- Для внешнего change без такого provenance approval диалога отсутствует по определению. MR относится к change только если его first-parent diff изменил `openspec/changes/<slug>/tasks.md`; его merge commit становится pin.
- Если точного MR для `created_from_sha` нет, сохраняется совместимый путь обычного push-import: pin остаётся `created_from_sha`, без заявления об approval через MR. Если MR есть, но его diff не менял этот tasks.md, adoption блокируется как посторонний источник.
- Повторный импорт не меняет `created_from_sha`, если проекция change осталась той же. Иначе любой посторонний merge на default-ветку отвязал бы принятый MR от change и заблокировал adoption либо молча перевёл бы его в legacy-путь.
- Изменённые после merge bytes не наследуют одобрение. Они становятся источником только через следующий review и merge MR.
- REST и MCP вызывают общий resolver, чтобы одинаково классифицировать источник и выбирать pin. Ошибка чтения MR/diff отличается от ситуации, когда для SHA нет MR.

Так сохраняется существующий push-import без MR, но merge-коммит не переносит approval между несвязанными change'ами.