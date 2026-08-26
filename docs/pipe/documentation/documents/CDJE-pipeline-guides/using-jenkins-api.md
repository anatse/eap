# Использование API Jenkins для запуска компонента Deploy tools (CDJE)

## Описание

Продукт может запускаться при помощи [API Jenkins](https://www.jenkins.io/doc/book/using/remote-access-api/) с использованием HTTP POST запросов.

Пример запроса к Jenkins Job с передачей текстовых параметров `id` и `verbosity`:

```text
curl JENKINS_URL/job/JOB_NAME/buildWithParameters \
  --user $USER:$TOKEN \
  --data id=123 \
  --data verbosity=high
```

В запросе используется Jenkins токен, для его получения пройдите следующие шаги:
1. Авторизуйтесь под своей учетной записью в Jenkins.
2. В интерфейсе нажмите на наименование своей учетной записи (в верхнем правом углу).
3. Нажмите на кнопку `Настроить | Configure` в списке слева.
4. Используйте `Добавить новый токен | Add new Token` кнопку для генерации нового токена.
5. После создания необходимо **скопировать токен**. В дальнейшем токен не доступен для просмотра.

Для каждого вида Job отличается минимальный набор требуемых для запуска параметров. 
Рассмотрим удаленный запуск на примере двух типов Job: `Service`, `Deploy`. 

> Обратите внимание, набор параметров зависит от варианта конфигурации данной инсталляции DOT, 
> в этой инструкции представлены наиболее часто встречающаяся конфигурация

## Service Job

Набор обязательных параметров: 
- **SERVICE_VERSION** — релиз CDJE для обновления (возможные значения: `service` | `service_release/D-01.*`);
- **CONFIG_DIR**  — директории конфигураций в соответствии с настройками Jenkins job (возможные значения: зависит от списка в настройках Job: `CONFIG_DIR_LIST`);
- **ARTIFACT_TYPE** — артефакт, который необходимо обновить (возможные значения: `PIPELINE` | `PIPELINE_AT` | `PIPELINE_SCHEDULER` | `PIPELINE_ORCH` | `COMMON`);
- **ARTIFACT_VERSION** — версия артефакта;
- **PARAMS** — набор сценариев в виде: `сценарий:true`, `сценарий2:true`, ... например: `MIGRATION:true,MIGRATION_SUBSYSTEMS:true`.

Пример запуска:

```text
curl JENKINS_URL/job/JOB_NAME/buildWithParameters \
  --user $USER:$TOKEN \
  --data SERVICE_VERSION=D-01.001... \
  --data CONFIG_DIR=b1,b2
  --data ARTIFACT_TYPE=COMMON
  --data ARTIFACT_VERSION=D-01.001...
  --data PARAMS=MIGRATION:true,MIGRATION_SUBSYSTEMS:true
```

## Deploy job

- **CONFIG_DIR**  — директории конфигураций в соответствии с настройками Jenkins job (возможные значения: зависит от списка в настройках Job: `CONFIG_DIR_LIST`);
- **SUBSYSTEM** — список функциональных подсистем определенных для конкретной среды (возможные значения: `EXAMPLE_FP`);
- **DISTRIB_VERSION** — версия дистрибутива, используемая при развертывании;
- **OSE_CLUSTERS** — опциональный параметр, определяющий кластер для развертывания в OpenShift (при невыбранном значении развертывание произойдет во все кластеры);
- **PARAMS** — набор сценариев в виде: `сценарий:true`, `сценарий2:true`, ... например:`[BRANCH:R20.1,MIGRATION_FP_CONF:true,WAS_ALL:true]` в начале списка **PARAMS** указывается ветка в репозитории конфигураций подсистемы, например: `BRANCH:R20.1`; 

Пример запуска:

```text
curl JENKINS_URL/job/JOB_NAME/buildWithParameters \
  --user $USER:$TOKEN \
  --data CONFIG_DIR=b1,b2
  --data SUBSYSTEM=EXAMPLE_FP
  --data DISTRIB_VERSION=D-01.001...
  --data OSE_CLUSTERS=example
  --data PARAMS=BRANCH:R20.1,MIGRATION_FP_CONF:true,WAS_ALL:true
```
