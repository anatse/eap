# Доказательство: живой прогон роли propose 2026-09-30

Стенд: платформа из рабочего каталога, контроллер и воркеры в `platform-dev`. Модель
`google/gemma-4-26b-a4b-it` (профиль `openai-compatible-coding-propose` v5, развёртывание
`gemma-4-26b-a4b-it-free`). Прогон вёл человек через интерфейс; события беседы и run'ы читались
через MCP, лог контроллера и сервера — с кластера и из `server.log`.

Беседа `8c04ef9c-68ed-420c-b378-aa64e404e14a`, запрос: «сделать постановку, нужно добавить
полный лог общения в диалоги».

## Ход

| Run | Исход | Что было |
|---|---|---|
| `7a967977…` | `needs_input` | три общих вопроса: компонент, хранение, метаданные |
| `3aaf6fdf…` | `needs_input` | три вопроса, один из них — «каков текущий механизм хранения диалогов» (ответ в коде) |
| `caf7eb6c…` | `proposal_created` | попытка 1 отклонена валидатором (`spec_unreadable`, четыре `task_without_evidence`), попытка 2 принята; MR `471b1e60…`, change `dialogue-log-visibility` |

Использовано в последнем run'е: 41844 входных, 2022 выходных токена. Инструменты каждого run'а:
`get_proposal_context`, `get_working_agreement`, `allocate_requirement_ids`,
`semantic_search_specifications`, `semantic_search_files`, один `get_file_content`,
`submit_proposal`.

## Наблюдения (источник требований `REQ-AAP-011…015`)

1. Код диалогов (`apps/server/src/conversations.rs`, миграция `0125-conversation.sql`) не читался.
   Задача 1.1 предложила «новую схему для полного логирования сообщений», хотя таблица
   `conversation_event` уже хранит каждое сообщение постоянно и по порядку.
2. Вопрос «каков текущий механизм хранения диалогов» задан человеку; ответ «посмотри сам» не
   заставил агента открыть код.
3. `sources` события `proposal_created`: файлы `demo/evidence/…`, `REQ-AGENT-SDD-020…034`,
   `REQ-AOBS-002`, `REQ-CR-003`, `REQ-OPS-001/006`, `openspec/project.md`; ни одного файла кода.
4. `proposal.md` — один абзац на английском без разделов `Why`, `What changes`, `Impact`.
5. Ловушки задач: «button is placed incorrectly or doesn't trigger log view», «log view is messy
   or doesn't show all messages» — оценки, а не ложные успехи.

6. Событие 13 беседы (05:43:34): `kind=request`, `action=clarification`, текст «Ты же не посмотрел
   реальный код…». Run не запустился. Тот же текст обычным сообщением (событие 14, 05:45:19)
   запустил run `3b67481b…` (событие 15 `proposal_started`). Единственный потребитель
   `clarification` в коде — `approval` (`apps/server/src/conversations.rs`, `clarification_event_id`).

## Побочная находка: не относится к роли

Первый запрос диалога завис: run `9b55a685…` остался в `created`, потому что сервер вернул 500 на
выдачу ключа модели (`vault transit request failed: 400 … cipher: message authentication failed`),
а токен run'а выдаётся один раз, и повторная сверка контроллера бесконечно писала «grant Secret is
missing after controller restart». Диалог при этом показывал «агент работает над предложением».
После повторного ввода ключа прогон прошёл. Это дефект цепочки управляемых Job'ов (контроллер),
а не роли `propose`; оформляется отдельно.
