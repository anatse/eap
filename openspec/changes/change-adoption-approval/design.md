## D1. Источник определяет approval gate и pin

Классифицировать change по durable proposal provenance, а не создавать диалог для удобства adoption.

- Для provenance, связанного с внутренней intent-сессией, request proposal требует approval текущих intent/spec SHA до создания или dispatch задачи. Adoption дополнительно проверяет, что MR слит и соответствует той версии, из которой был создан proposal.
- Review amendment сохраняет исходные `approved_commit`, intent SHA и spec SHA. Событие `proposal_updated` связывает изменённую версию proposal с её MR; source pin берётся из merge commit этого MR. Если amendment ссылается на другую пару intent/spec SHA, adoption блокируется.
- Для внешнего change без такого provenance approval диалога отсутствует по определению. MR относится к change только если его first-parent diff изменил `openspec/changes/<slug>/tasks.md`; его merge commit становится pin.
- Источник — последний merged MR, чей first-parent diff менял `openspec/changes/<slug>/tasks.md` и чей merge-коммит уже входит в импортированную историю. Посторонний merge (diff не трогал этот tasks.md) игнорируется, а не блокирует adoption и не становится pin.
- Если подходящего MR нет, сохраняется совместимый путь обычного push-import: pin остаётся `created_from_sha`, без заявления об approval через MR.
- Повторный импорт не меняет `created_from_sha`, если проекция change осталась той же. Иначе любой посторонний merge на default-ветку отвязал бы принятый MR от change и заблокировал adoption либо молча перевёл бы его в legacy-путь.
- Изменённые после merge bytes не наследуют одобрение. Они становятся источником только через следующий review и merge MR.
- REST и MCP вызывают общий resolver, чтобы одинаково классифицировать источник и выбирать pin. Ошибка чтения MR/diff отличается от ситуации, когда для SHA нет MR.

Так сохраняется существующий push-import без MR, но merge-коммит не переносит approval между несвязанными change'ами.