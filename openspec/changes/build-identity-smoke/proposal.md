# Build identity backend для Dev verification

## Why

В платформенном master `710da35c9b99a8268b3a0f9d189cc5ee53a8cd9b` Dev verification требует параметр `code_sha` (`apps/server/src/dev_verification.rs:117`), но поиск этого master не обнаружил backend build-info endpoint или `APP_BUILD_GIT_SHA`/`get_backend_build_info`. Поэтому проверяемый commit запроса пока нельзя сопоставить с реально работающим backend.

## What changes

Добавить build metadata с точным Git SHA сборки backend, авторизованный REST/MCP просмотр этой идентичности и сравнение с `code_sha` в Dev verification. Отсутствующий SHA и несовпадение должны оставаться явным отрицательным результатом.

## Impact

Изменение затрагивает сборку backend, диагностический REST/MCP-контракт и Dev verification. Существующий Jenkins `dev-jenkins` proof stand может проверить передачу параметра через адаптер, но его echo не доказывает, что приложение было развёрнуто или запущено. Dev evidence должна называть фактически наблюдавшийся источник SHA.
