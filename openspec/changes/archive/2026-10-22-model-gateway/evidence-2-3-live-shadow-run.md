# Model Gateway 2.3: живой прогон shadow

Дата: 2026-10-16. Стенд: dev-stack на узле `fedora`, gateway из master `dcf3cbb13` (две реплики), controller и worker из тех же коммитов.

## Что запускалось

Один вопрос explorer'у к репозиторию (read-only managed run) на deployment `deepseek-v4-flash` внешнего провайдера. Run закреплён в режиме `shadow`
(поле `gateway_mode` run'а, закрепляется при создании). Controller получил адрес gateway переменной `APP_MODEL_GATEWAY_URL` (скрипт
`scripts/run-agent-controller-k8s.sh`), gateway развёрнут `scripts/run-model-gateway-k8s.sh up`. Ключ провайдера лежит в хранилище платформы
(страница Models показывала «Gateway допускает вызовы»).

## Что наблюдалось

В Job'е run'а `AGENT_WORKER_MODEL_URL` указывает на gateway (`…/v1/deployments/{id deployment'а}`), а ключом модели служит grant самого run'а, не ключ
провайдера: до провайдера этот Job мог дойти только через gateway. Run завершился `explore_answered`.

Отчёт `scripts/run-model-gateway-k8s.sh report` по последнему run'у (после обновления образа worker'а):

| вызов | сверка | вход gateway | вход worker | выход gateway | выход worker | исход |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | match | 1449 | 1449 | 67 | 67 | success |
| 2 | match | 1575 | 1575 | 65 | 65 | success |
| 3 | match | 1793 | 1793 | 47 | 47 | success |
| 4 | match | 2400 | 2400 | 103 | 103 | success |

Строк ledger у run'а 4, различных ключей запроса 4, наблюдённых вызовов 4: расход записан worker'ом один раз на вызов, gateway ledger не писал.

Весь итог по таблице наблюдений на стенде: `match` 4, `not_comparable` 6. Шесть несравнимых — два более ранних run'а на старом образе worker'а, который не посылал
`X-Request-Key`: gateway их наблюдал (сумма входа 7112 и выхода 375 первого из них совпала с итогом run'а, который собрал worker), но сравнить поэлементно было не с чем.

## Как дошли до результата (что пришлось исправить на стенде)

- Образ gateway не был развёрнут, скрипта развёртывания не было: добавлен `scripts/run-model-gateway-k8s.sh`.
- Job'ы брали образ worker'а из registry стенда (`localhost:5000/agents/managed-agent-worker`, собран до того, как worker начал присылать заголовки);
  образ каталога `managed-agent-worker` обновлён до нового digest, controller перечитал каталог (раз в 30 секунд) и следующий Job пошёл на новом образе.
- Журнал gateway был пуст не из-за отсутствия расхождений, а из-за того, что процесс логировал только ошибки: уровень по умолчанию `info`.
- Таблица сверки читается командой `report`, а не SQL-клиентом.

## Что не доказано

Режим `enforce` (worker по-прежнему делает admit и report, 4.3 не сделан); поведение при остановке реплики gateway, пока он ждёт отчёт worker'а (наблюдение останется
`pending` и не пересчитывается); recovery Job; три и более параллельных run'а; провайдер с usage не в формате OpenAI.
