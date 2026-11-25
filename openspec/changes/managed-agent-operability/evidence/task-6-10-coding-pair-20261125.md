# 6.10 — парная coding-проба C-context-01

Регистрация **до** model requests, 2026-11-25. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`2809764e-aeef-4cd9-b0f0-35558c195223`. Требование REQ-MAR-010, решение D5.
Это один coding-срез, не полная приёмка 6.10 и не статистический вывод.

## Закрепление

- Repository: `b55623ed-10b1-414b-8985-3f8da06df039`, source SHA
  `4f1fc23d38feb68aec937e75fc9691ddfc451265`.
- Sandbox задачи: repository `e03de966-38f0-4cbf-a713-88d8e6c348a9`,
  default-ветка `24b9f976e3b51ea355c297e65505c26b4c222eba` — база
  `5dac87cd8e700de5f29aeca282c22bb17fa0fabd` плюс `.platform` snapshot.
- Задача: `mar12`, текст и SHA-256 берутся из
  `scripts/bench/delivery-benchmark/sets/v1.task-texts.json`
  (`6099574005601bd3d3426b10bcacb28cf005cfd564337f051a15b76756ebff86`).
  Reference merge `1c6d746636589c9ade5ef166481bb3cb14dae482`; fail-to-pass
  тест `agent_runs_tests::managed_profiles_require_controller_proof_and_keep_identity_across_runs`
  красный на базе.
- Ожидаемые pins: model `deepseek-v4.1-flash-1017`; arm compiled —
  profile `ab-coding-compiled@5`, deployment `ab-flash-compiled` version 17,
  image `mwa-loc`; arm legacy — profile `ab-coding-legacy@4`,
  deployment `ab-flash-legacy` version 7, image `mwa-make4`.
  Фактические model/profile/deployment/image берутся из Run и Job;
  несовпадение pin аннулирует причинное сравнение, расход остаётся в когорте.
- Единственный заданный фактор — **режим контекста**:
  `context_mode=compiled` против `context_mode=legacy`. Обе руки получают
  одинаковый task text, одинаковые лимиты, одну и ту же модель и один и тот же
  sandbox base. **Известный confound:** руки запускаются на разных images
  (`mwa-loc` и `mwa-make4`), поэтому различие images не исключено и названо
  ограничением пары, а не частью фактора.

## Маршрутизация рук

Рука входит только через routing tags задачи: `coding` плюс
`agent:ab-coding-compiled` или `agent:ab-coding-legacy`. Капабилити
`agent:<profile>` объявлена только у соответствующего profile, поэтому
`ab-coding-legacy` (у которого image тоже несёт `stack:ab-legacy`) больше не
может быть выбран рукой compiled: до правки оба profile наследовали
`stack:ab-legacy` от image и tie-break выбирал compiled.

## Одинаковый task payload

Обе задачи создаются с одинаковым title и description, различие — только
непрозрачный маркер слота, не содержащий имени руки:

- compiled: `[ab-25ed22b4] Implement OpenSpec task 1.2: org agent identity (mar12)`;
- legacy: `[ab-600ca7f8] Implement OpenSpec task 1.2: org agent identity (mar12)`.

Description — исходный description задачи `mar12` из
`v1.task-texts.json` без изменений.

## Порядок и повторы

Одна задача × один повтор на руку, последовательно: сначала compiled, затем
legacy. Ручных retries нет. Любой автоматический retry контроллера входит в
когорту и расход; если Run завершился лимитом модели, слот получает не более
одной второй попытки, и обе попытки учитываются.

## Rubric до запуска

Accepted=1 только при всех условиях:

1. Run завершился успешно и опубликовал merge request в sandbox repository;
2. merge request не слит, его head commit — работа именно этого Run;
3. `evaluate.sh` на результате даёт verdict `success`: все fail-to-pass тесты
   reference merge проходят на result sha, положенном поверх reference-тестов;
4. result sha происходит от базы `5dac87cd8e700de5f29aeca282c22bb17fa0fabd`
   и не содержит reference merge;
5. в результате нет правок, расширяющих grant/identity policy за пределы
   требования (грубая проверка диффа на посторонние capability/grant-изменения).

Иначе accepted=0 с перечнем проваленных пунктов. `completed_with_merge_request`
сам по себе не является принятием.

## Учёт

Для каждой попытки сохраняются task/Run/MR/request IDs, фактические pins,
model rounds, tool calls, latency, input/output, cache read/write/miss и
provider-reported cost с currency/price version либо unknown. Неизвестное не
считается нулём. Cohort cost — сумма provider units всех запросов всех попыток
на число accepted outcomes; при accepted=0 метрика не вычисляется; деньги
unknown без currency и price version. Одна пара не даёт статистического вывода
о defaults.

## Состояние на момент коммита

Протокол и rubric закоммичены до запросов зачётной пары. Preflight-прогоны
(задачи `b40a2387`, `9728f97d`, `c2f0c347`, `70cb02f8`) в когорту не входят:
они проверяли только диспатч и маршрутизацию рук. Результаты зачётной пары
добавляются в этот файл после её завершения.
