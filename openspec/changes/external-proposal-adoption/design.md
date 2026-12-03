# Дизайн: adoption поздних merged amendments

## Контекст

Исходный proposal change может пройти внутреннее одобрение и затем получить отдельную принятую MR-дельту. Для `repository-mirrors` первоначальный approved commit `2de43636…` содержит задачи 1–5. Отдельный merged amendment MR `80f40985-d194-4a61-b739-3b039a6cc172` с commit `f79da238…` расширил tasks.md до среза 6; полный tasks.md на этом snapshot содержит 16 задач. Текущий fence выбирает initial conversation approval по slug и игнорирует позднюю Git-историю amendment.

## Решение D1

Хранить отдельно provenance исходного proposal и provenance каждого позднего amendment. Исходный proposal остаётся привязан к точному одобренному intent/spec и его approved commit. Для adoption полной версии change выбирать наиболее поздний подтверждённый source snapshot, который содержит полный текущий proposal/spec/tasks набор; merged MR, изменивший change, является подтверждением amendment. Проверять связь merge commit и source snapshot, точный change path и хэш полного tasks.md. Поздняя правка после последнего принятого snapshot остаётся блокером до следующего merged amendment.

## Ограничения

Не снимать approval fence с исходного conversational proposal, не использовать движущуюся ветку вместо commit, не принимать незлитый MR и не создавать approval rows автоматически. Принятые задачи и статусы существующего repository change не пересоздавать и не усекать.

## Ожидаемый результат preview для воспроизведения

Для `repository-mirrors` preview должен отдельно показывать первоначальный conversational approval на `2de43636…` и выбранный source snapshot позднего amendment MR `80f40985-d194-4a61-b739-3b039a6cc172`, слитый в `f79da2381d44669363a93003c5c854956b763248`. Adoption закрепляет именно `f79da238…`, только если `tasks.md` на этом commit совпадает с хранимым change. Если файл изменён после `f79da238…`, preview снова возвращает `source_out_of_sync`.

## Проверка

Интеграционные тесты используют исходный proposal commit, настоящий merged amendment MR и настоящий tasks.md на merge commit: исходный approval остаётся проверяемым; amendment с задачами 6.1–6.9 проходит preview/apply на соответствующем source snapshot; post-merge изменение файла снова даёт `source_out_of_sync`; существующие done task rows и связи сохраняются.