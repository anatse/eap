# Дизайн: adoption внешних OpenSpec changes

## Контекст

Текущий fence начинает с `change.created_from_sha`. Доказательство внутреннего proposal извлекается через provenance-событие conversation; при отсутствии такого события система возвращает fallback identity `created_from_sha`. Для внешнего MR этот путь не связывает change с его merge-коммитом, поэтому последующая версия `tasks.md` не может быть закреплена корректным источником.

## Решение

D1. Определять источник change по сохранённому provenance: внутренний intent/spec conversation либо внешний merged proposal MR. Требовать точного human approval только в первом случае. Для внешнего источника разрешать adoption на подтверждённом merge commit связанного MR, при условии что именно этот коммит содержит соответствующий change. Pin и хэш tasks.md записывать в identity. Изменение tasks.md после merge оставлять блокером до нового merged MR.

## Ограничения

Не ослаблять проверку внутренних approvals, не принимать незлитый MR, не доверять текущей вершине ветки вместо merge commit, не создавать approval rows автоматически. Источник должен быть доказан repository change provenance и Git ancestry.

## Проверка

Интеграционные проверки используют настоящий OpenSpec `tasks.md` и MR/merge commit: внешний merged change без conversation provenance проходит preview/apply; внутренний change без точного approval блокируется; обновление tasks.md после merge снова даёт `source_out_of_sync`.