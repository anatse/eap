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

Оба варианта выполнены последовательно, A затем B, после коммита протокола
`b855bbf9e3f4e0e5f49b14e0b90378930047af1d`. Ручных retries не было.

| Вариант | Session / task / Run | MR | Requests / calls | Input / output | Cache read / miss / write | Active latency | Provider cost | Accepted |
|---|---|---|---:|---:|---:|---:|---|---:|
| A, без подсказки | `baf04bcd-9bb5-4a5c-922b-3d059cbb875c` / `4b5e0748-a134-4ee3-a81a-541dc5c34540` / `16541f47-e137-460e-9e15-559011b876ef` | `5306e712-2db7-4c4d-b114-60ae91855ddc` | 19 / 66 | 225,054 / 4,994 | 206,080 / 18,974 / 0 | 128.7 s | unknown | 1 |
| B, точная подсказка | `19a4c119-ff91-4bb5-9690-92b932ca9430` / `8bc1160f-3dc0-451d-29ee-bc580a7620fc` / `1ec67650-e362-402f-adbe-dec77b1eecce` | `aa73f19a-aff3-4e2c-ad30-6db14ce6df6f` | 9 / 29 | 63,219 / 4,908 | 51,968 / 11,251 / 0 | 64.7 s | unknown | 1 |
| Cohort | — | — | 28 / 95 | 288,273 / 9,902 | 258,048 / 30,225 / 0 | — | unknown | 2 из 2 |

Pins совпали у обоих Run: `deepseek-v4.1-flash-1017`, Propose profile
`openai-compatible-coding-propose@17`, deployment
`924e1634-31a1-4631-9d52-36cabf8fbdd9` version 11. Image digest не прочитан для
обоих Jobs (Job уже удалён), поэтому строгая причинная эквивалентность image не
подтверждена; сравнение остаётся парой с этим ограничением.

Оба черновика проходят rubric: ровно один ADDED requirement в capability
`task-resource-binding`, правило про пустой `repositories: []`, отказ `adopt`
до создания задач с кодом `empty_scope`, `Источник:` указывает на реально
прочитанный `openspec/specs/task-resource-binding/spec.md`, другие требования и
capability не тронуты. A дал `REQ-TRB-008`, B — `REQ-TRB-009`; оба MR — draft,
открыты и не сливаются.

Наблюдение пары: точная подсказка источника дала тот же принятый результат за
9 requests вместо 19, 63,219 input вместо 225,054 и 64.7 s вместо 128.7 s.
Все провайдерские receipts не содержат `credit`, `currency`, `price_source`,
`price_version` и `amount_micros`: денежная стоимость unknown, не 0, поэтому
cost per accepted в деньгах не вычисляется. В provider units: 28 requests на 2
принятых результата, 144,136.5 input и 4,951 output на принятый результат;
credit per accepted unknown.

Это один sample query-formulation/retrieval; он не доказывает production
default, не заменяет coding/advisor/compaction/cache и не закрывает 6.10.
