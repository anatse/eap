# 6.10 — парная Propose-проба P-tools-01

Регистрация **до** model requests, 2026-11-25. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`2809764e-aeef-4cd9-b0f0-35558c195223`. Требование REQ-MAR-010, решение D5.
Это один Propose-срез, не полная приёмка 6.10 и не статистический вывод.

## Закрепление

- Repository: `b55623ed-10b1-414b-8985-3f8da06df039`, source SHA
  `5049ae47f44889ab169e1655fde03787fb221502`.
- Ожидаемые pins: model `deepseek-v4.1-flash-1017`, profile
  `openai-compatible-coding-propose@17`, deployment
  `924e1634-31a1-4631-9d52-36cabf8fbdd9` version 11. Фактические model/profile/
  deployment/image берутся из Run и Job; несовпадение image digest аннулирует
  причинное сравнение, расход остаётся в когорте.
- Единственный заданный фактор — **наличие точной подсказки источника в
  инструкции proposal'у**. Сообщение беседы, вопрос, rubric, лимиты, model,
  profile, deployment и image одинаковы. Это проверка retrieval-стратегии
  Propose, не effect masking/compaction/cache и не production default.

## Одинаковое сообщение беседы

> Нужно добавить в спецификацию системы правило: если `scope.yaml` change'а
> содержит пустой список репозиториев, adoption обязан отказать до создания
> задач с кодом `empty_scope`. Опирайся на существующую спецификацию привязки
> задач к репозиториям.

## Варианты

Оба запускаются через `request_proposal` в отдельных intent-сессиях, одна
попытка каждого, последовательно A затем B, без ручных retries. Любой
автоматический retry входит в когорту и расход.

- **A (без подсказки):** «Напиши proposal для change
  `bench-propose-pair-a-20261125` по сообщению. Найди источник сам; в требовании
  укажи `Источник:` с реально прочитанным файлом.»
- **B (точная подсказка):** то же, плюс «Источник:
  `openspec/specs/task-resource-binding/spec.md` (capability
  `task-resource-binding`, REQ-TRB-002/003).»

Версии intent/spec в сессиях не одобрены человеком: proposal создаётся, но не
может быть принят или слит. Это не влияет на качество черновика и не заменяет
human approval.

## Rubric до запуска

Accepted=1 только при всех условиях:

1. Run завершился `proposal_created` и создан один draft MR;
2. change содержит ровно один ADDED requirement в capability
   `task-resource-binding` (без REMOVED/MODIFIED и без других capability);
3. текст требования утверждает: пустой список репозиториев в `scope.yaml`
   (`repositories: []`) ведёт к отказу adoption до создания задач, и называет
   код `empty_scope`;
4. требование содержит `Источник:`, указывающий на реально прочитанный
   `openspec/specs/task-resource-binding/spec.md` (допустимы уточнения строки/
   REQ-id); ссылка на другой файл или выдуманный путь — провал grounding;
5. нет правок существующих требований и посторонних файлов proposal'а.

Иначе accepted=0 с перечнем проваленных пунктов. Outcome `proposal_created`
сам по себе не является принятием.

## Учёт

Для каждой попытки сохраняются session/task/Run/MR/request IDs, фактические
pins, tool calls, rounds, latency, input/output, cache read/write/miss и
provider-reported cost с currency/price version либо unknown. Неизвестное не
считается нулём. Cohort cost — сумма provider units всех запросов всех попыток
на число accepted outcomes; при accepted=0 метрика не вычисляется; деньги
unknown без currency и price version. Одна пара не даёт статистического вывода
о defaults.

## Результаты

Заполняются после обоих запусков, отдельным коммитом; этот раздел на момент
регистрации пуст.
