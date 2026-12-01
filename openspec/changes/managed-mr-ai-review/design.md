# Контекст

Платформа уже хранит MR-комментарии с diff anchors и follow-up задачи и запускает managed agent runs с профилями/skills. Нужен durable pipeline нескольких специализированных reviewer-агентов и синтезатора, который не публикует устаревший результат.

# Решения

## D1. Единственный триггер v1

Использовать case-insensitive фразу `AI Review` в title. Не добавлять labels и comment commands: пользователь выбрал title tag для MVP (message:6, message:8). Одно repo-level правило выключено по умолчанию. При открытии/reopen с маркером, его добавлении к открытому MR или новом head SHA при сохранённом маркере ставить работу в очередь.

## D2. Durable generation и идемпотентность

Хранить generation для `(repo_id, mr_id)` в PostgreSQL; увеличивать только при переходе маркера absent→present. Идентичность работы: `(repo_id, mr_id, head_sha, generation)`. Дедуплицировать event delivery, уникальными ограничениями БД предотвращать дубли при retry, рестарте и конкуренции. В PostgreSQL также хранить состояние запусков, task fingerprints и IDs сводок.

При новом SHA, удалении маркера или закрытии MR отменять работу best effort. Publish gate повторно получает title, SHA и статус MR; результат публикуется только если MR открыт, маркер сохранён, SHA совпадает, запуск не отменён.

## D3. Managed pipeline и бюджет

Переиспользовать managed execution/skills. Для каждого reviewer задаются модель, skills и focus; правило задаёт последовательный/параллельный режим и модель синтезатора. Максимум — 5 reviewer-агентов и 10 минут wall-clock. Все агенты read-only, diff передаётся как недоверенные данные.

Общий конечный token budget проверяется до первого model call. При превышении или невозможности подтвердить лимит запуск завершается без частичной публикации.

## D4. Findings и публикация

Синтезатор объединяет дубли и сохраняет provenance. Agreement count — эвристика, confidence — телеметрия. Line anchor допустим только для строки текущего diff; finding об отсутствии теста/проверки может использовать file-level anchor и дедуплицируется по `(file, category, normalized title)`.

По умолчанию публиковать одну сводку без inline-комментариев, только major/critical. Follow-up tasks выключены; при отдельном разрешении создаются только для critical. Fingerprint `(repo, MR, file, category, normalized title)` не включает SHA/generation, повторная проблема ссылается на существующую задачу.

Долговечно хранить сводки по MR/SHA/generation. При новом результате старую discussion SHOULD разрешить и добавить reply; если разрешение недоступно, использовать идемпотентный reply по старому comment ID и новому generation.

## D5. Вне v1

Нет labels, comment commands, нескольких правил, inline-комментариев, auto-approve и auto-merge. Права на комментарии и задачи разделены.