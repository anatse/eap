# Дополнительная настройка систем контроля версий (SCM-систем)

Данная функциональность позволяет настроить Jenkins job для работы с SCM-системами, отличными от Bitbucket. Все Jenkins job по умолчанию поддерживают работу с **Bitbucket**.
Дополнительные шаги не требуются, достаточно настройки по стандартной инструкции.

## Дополнительная настройка и особенности работы GitLab

### Service job

Интеграция с GitLab в Service job не поддерживает получение веток релизов динамически через UI. Релизы необходимо заранее прописать вручную в настройках Jenkins job, чтобы они стали доступны для миграции в UI:
1. В секции **Properties content** необходимо указать дополнительные параметры:
   - `SERVICE_RELEASES=` - перечислить версии **Service job** через запятую и без пробелов (названия веток, или можно просто указать `service`).
   Пример: `SERVICE_RELEASES=release_1,release_` или `SERVICE_RELEASES=service`.
   - `PIPELINE_RELEASES=` - указать нужные релизы пайплайна через запятую и без пробелов.
2. Произвести реконфигурацию Jenkins job (запуск Jenkins job без выбора параметров), убедиться в корректной работе функциональности получения списка веток из репозитория конфигураций компонента.

:::{note}
**Релизом** считается ветка из релизного репозитория.
:::

Список доступных параметров для указания релизов при работе с **GitLab**:
+ `SERVICE_RELEASES` - Релизы Service job
+ `COMMON_RELEASES` - Релизы common
+ `PIPELINE_RELEASES` - Релизы пайплайна
+ `PIPELINE_ORCH_RELEASES` - Релизы Orch job
+ `PIPELINE_AT_RELEASES` - Релизы AT
+ `PIPELINE_SCHEDULER_RELEASES` - Релизы Scheduler
+ `COMMON_REPOSITORY_RELEASES` - Релизы common-репозитория

### Deploy job

Чтобы поддержать работу Deploy job с репозиториями в GitLab, необходимо выполнить следующие настройки:
1. В секции **properties content** в настройках Deploy job добавить параметр, отвечающий за активацию работы с GitLab: `USE_GITLAB=true`.
2. В **Jenkins** завести credential с типом `GitLab Api Token` (Получить токен можно по инструкции от Gitlab [Инструкция по работе с API](https://docs.gitlab.com/user/profile/personal_access_tokens/)).
3. В **environment.json** в секции credentials добавить `"GitlabToken": "имя секрета в Jenkins"` и указать имя из **шага 2**.
4. В **subsystems.json** у приложения прописать параметр `"repoId": "ID репозитория"`. Тут нужно прописать ID репозитория в Gitlab. Это нужно для взаимодействия по API. Получить ID можно на странице репозитория [Find the Project ID](https://docs.gitlab.com/user/project/working_with_projects/#find-the-project-id).
5. Произвести реконфигурацию Jenkins job (запуск Jenkins job без выбора параметров), убедиться в корректной работе функциональности получения списка веток из репозитория конфигураций компонента.


## Дополнительная настройка и особенности работы с Platform V Works::SourceControl (VCS)

:::{attention}
Текущая версия DOT поддерживает интеграцию с API версии v3 продукта SourceControl.
:::

### Service / Deploy / SPO / ELK / Security job

Для настройки интеграции компонентов CDJE с API продукта SourceControl выполните следующий набор изменений (применимо для любой Jenkins job компонента CDJE):
1. В секции настроек Jenkins job **Properties content** укажите новый дополнительный параметр:
   - `SCM_TYPE=sourcecontrol` - параметр c типом VCS
2. В `environment.json` или в секции настроек Jenkins job **Properties content** добавить параметр `gitApiUrl` с указанием адреса (включая `tenant_code`) до API Source Control, в котором располагаются репозиторий `common`/`pipeline`/репозитории подсистем. 

Пример заполнения параметра для environment.json: 
```json
{
   /* ... */
   "gitBaseUrl": "https://<source_control_url>/api/v3/repos/<tenant_code>",
   /* ... */
}
```
3. После внесения изменений, произведите реконфигурацию Jenkins job (запуск Jenkins job без выбора параметров), убедитесь в корректной работе функциональности.
