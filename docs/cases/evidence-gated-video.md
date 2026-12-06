# Первый публичный видеокейс EAP — монтаж по фактическим скриншотам

Статус: сценарий и [скрипт монтажа](../../scripts/render-public-case.py) подготовлены; финальный MP4 с оригинальными снимками ещё не собран. Использовать сохранённые снимки испытания 3–4 декабря 2026 года, не имитировать живой интерфейс. Перед публикацией визуально проверить читаемость и отсутствие чувствительных данных. Формат: 16:9, 1920×1080, 60 секунд, английские титры, отдельная русская версия. Без новых запусков.

| Время | Источник кадра (в каталоге [screenshots](../evidence/public-agent-showcase/screenshots/)) | Титр EN | Титр RU |
| --- | --- | --- | --- |
| 0–5 | Текстовая заставка EAP | Don't trust the agent. Verify the result. | Не доверяйте отчёту агента. Проверяйте результат. |
| 5–13 | spec-req-auth-001.png | Requirement: reject expired sessions | Требование: отклонять истёкшие сессии |
| 13–21 | negative-mr-commits.png | Verify the exact candidate revision | Проверяем точный SHA кандидата |
| 21–34 | validation-red.png | Compilation succeeded. 2 passed. 2 failed. | Компиляция успешна. 2 теста пройдены, 2 нет. |
| 34–44 | negative-mr-checks.png, negative-mr.png | Required check failed. Merge blocked. | Обязательная проверка не пройдена. Слияние заблокировано. |
| 44–52 | managed-run-human-gate.png, continuation-run.png | Separate managed probe: approval recorded; continuation blocked. | Отдельный managed-прогон: решение записано, продолжение заблокировано. |
| 52–60 | Текстовая заставка | Read the evidence. Try EAP. github.com/anatse/eap | Изучите доказательства. Попробуйте EAP. github.com/anatse/eap |

Не показывать пустую очередь approvals как визуальное доказательство записи решения. Источник факта — итоговый инженерный отчёт. Отрицательный кандидат подготовлен специально, не агентом. Не показывать успешное слияние или агентный GREEN: их нет.

## Воспроизводимая сборка

Из корня checkout этой ветки, на Linux с Python 3, Pillow, DejaVu Sans (путь в скрипте), FFmpeg с libx264 и ffprobe:

```bash
python3 scripts/render-public-case.py --language en --output /tmp/eap-case-en.mp4
python3 scripts/render-public-case.py --language ru --output /tmp/eap-case-ru.mp4
```

Скрипт сверяет Git blob SHA шести оригинальных PNG перед монтажом. Используются фрагменты реальных снимков, статические заставки и титры; без озвучки. MP4: 1920×1080, 30 fps, H.264, 60 секунд. Подготовленный текст озвучки можно использовать при отдельном монтаже.

Проверка автора: шесть исходных снимков просмотрены через GitHub connector, области кадрирования выбраны по реальному содержимому. Два языка проверены на синтетических тестовых кадрах; EN smoke encode дал ровно 60 секунд, H.264, 1920×1080; файл скрипта в GitHub совпадает по Git blob SHA с локально проверенным. Из-за отсутствия сетевого доступа в среде кодирования PNG из GitHub не удалось перенести для финального рендера. Тестовые кадры и MP4 не публикуются. Финальный EN/RU рендер и визуальный просмотр результатов остаются обязательными перед публикацией. Снимки `negative-mr.png` и `negative-mr-checks.png` имеют одинаковый Git blob SHA; в ролике используется один из них, а не инсценируется отдельный экран.

## Voiceover (EN)

A coding agent's report is not proof that its change meets the requirement. In this experiment, EAP checks a deliberately incorrect Rust implementation against a versioned OpenSpec requirement. The candidate compiles successfully. But two of four behavioral tests fail. The platform records the failed check against the exact commit and refuses to merge it. A separate managed-agent probe also triggered a human approval gate, but did not complete after approval. We documented that blocker instead of presenting a successful autonomous run. Explore the evidence and try the evaluation installer. EAP: one specification, a team of agents, a result you can verify.

## Озвучка (RU)

Отчёт ИИ-агента не доказывает соответствие изменения требованию. В этом испытании EAP проверяет заведомо неправильную реализацию на Rust по версионируемому требованию OpenSpec. Кандидат успешно компилируется. Но два из четырёх поведенческих тестов не проходят. Платформа связывает результат с точным коммитом и блокирует слияние. В отдельном испытании управляемый агент дошёл до согласования человеком, но после одобрения не завершил задачу. Мы зафиксировали этот блокер, а не инсценировали успех автономного исполнения. Изучите доказательства и попробуйте демо EAP.

## Публикация

В описании ролика: [кейс EN](evidence-gated-acceptance.md), [кейс RU](evidence-gated-acceptance.ru.md), [релиз](https://github.com/anatse/eap/releases/latest), [ограничения](../evidence/public-agent-showcase/final-engineering-review.md). Подпись: recorded screenshots from an engineering experiment, not a live replay. Демо Docker Compose не содержит готового Kubernetes-стенда этого испытания.
