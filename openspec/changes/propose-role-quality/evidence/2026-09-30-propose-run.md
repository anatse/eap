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

## Run после уточнения: читал ли он код

Run `3b67481b…` (05:45:25–05:45:53, обычное сообщение с просьбой посмотреть реальный код), исход
`needs_input`. Пути прочитанных файлов в трассе run'а в платформе не видны (`resource_ref`
пустой у `get_file_content`), они взяты из лога Job'а воркера (`propose_tool`):

| Раунд | Инструмент | Аргумент |
|---|---|---|
| 2 | `semantic_search_files` | «dialogs conversation logs agent interaction database schema» |
| 3 | `get_file_content` | `db/changelogs/0125-conversation.sql` |
| 4 | `get_file_content` | `db/changelogs/0111-agent-checkpoint-retention.sql` |
| 5 | `semantic_search_files` | «agent interactions API handlers React components conversation logging» |
| 6 | `get_file_content` | `crates/metadata/src/conversation.rs` |
| 7 | `get_file_content` | `web/src/pages/RepoConversationPage.tsx` |

Итог: после прямого указания агент прочитал схему, репозиторий метаданных и страницу беседы и
задал вопросы по существу (у `agent_checkpoint` есть `expires_at`, у `conversation_event`
очистки нет). Не прочитаны `apps/server/src/conversations.rs` (API диалогов) и код, который
пишет обмен воркера с моделью, то есть «реализация взаимодействия с ИИ агентом». Вопрос о сроке
хранения повторяет тот, на который человек ответил в событии 5. Наблюдение для `REQ-AAP-012`:
чтение кода началось только после явной просьбы человека, сам агент в первых трёх run'ах его не
начинал. Наблюдение по трассе: путь прочитанного файла должен быть виден в трассе run'а, иначе
`REQ-AAP-011` и `REQ-AAP-012` нельзя проверить, не открывая лог Job'а.

## Побочная находка: не относится к роли

Первый запрос диалога завис: run `9b55a685…` остался в `created`, потому что сервер вернул 500 на
выдачу ключа модели (`vault transit request failed: 400 … cipher: message authentication failed`),
а токен run'а выдаётся один раз, и повторная сверка контроллера бесконечно писала «grant Secret is
missing after controller restart». Диалог при этом показывал «агент работает над предложением».
После повторного ввода ключа прогон прошёл. Это дефект цепочки управляемых Job'ов (контроллер),
а не роли `propose`; оформляется отдельно.
