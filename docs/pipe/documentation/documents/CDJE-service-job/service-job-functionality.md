# Service job. Функциональные возможности

## 1. Общие функции

### 1.1. Реконфигурация

**Входные параметры:**

```yaml
  Без параметров, нажать кнопку "Собрать" / "Build now".
```

**Результат:**

Jenkins Job произведет автоматическую настройку входных параметров для отображения в "Собрать с параметрами" Jenkins.

***

## 2. Работа со сценарием "PIPELINE"

### 2.1 Миграция пайплайна

**Входные параметры:**

```yaml
CONFIG_DIR: b1
ARTIFACT_TYPE: PIPELINE  
ARTIFACT_VERSION: release/D-01.038.172-11404 # ПРИМЕР
PARAMS: MIGRATION
```

**Результат:**

1. В репозитории **common** появится следующий набор файлов (если указан **CONFIG_DIR**, то данные файлы будут расположены в соответствующей директории):
    + ***environment.json*** - основной конфигурационный файл пайплайна (если файл отсутствует, то создается, если есть, то миграция выполняется) - *миграция выполняется при помощи **environment.json** из релиза*.
    + ***version.conf*** - версии (пайплайна, common, скриптов) (если отсутствует, то создается, если есть, то миграция выполняется).
2. В репозитории пайплайна будет создана ветка `release/D-01.038.172-11404` .
3. ***version.conf*** – содержит корректную версию пайплайна (`release/D-01.038.172-11404`).
4. В файле ***environment.json*** будут обновлены блоки: **ENVIR** и **_default**

### 2.2. Реконфигурация связанных Jenkins job

**Входные параметры:**

```yaml
CONFIG_DIR : core/b1 (ИЛИ ENVIR_BLOCKS=b1)  
ARTIFACT_TYPE : PIPELINE / PIPELINE_SPO  
ARTIFACT_VERSION : # Любая версия пайплайна 
PARAMS : JOBS_RECONF_ALL
```

**Результат:**

+ Реконфигурация Jenkins Job, указанных в ***jenkinsJobs.conf*** выбранных блоков (в данном случае это только **core/b1**).


### 2.3. Миграция скриптов для запуска job

**Входные параметры:**

```yaml
CONFIG_DIR: b1, b2, b3, ... # все блоки или один из блоков
ARTIFACT_TYPE: PIPELINE  
ARTIFACT_VERSION: release/D-01.038.172-11404 # Пример версии
PARAMS: MIGRATE_DEPLOY_SCRIPTS
```

**Результат:**

На стенде в SCM репозитории пайплайна должна обновиться ветка **_master_**. В эту ветку будут загружены скрипты запуска job **deploy-fpi\*.groovy** из текущей версии **Service job**. Данный механизм необходим для возможности использования схлопнутой структуры (**CONFIG_DIR_LIST**)
***

## 3. Работа со сценарием "PIPELINE_AT"

### 3.1. Миграция нового релиза пайплайна для АТ job

**Входные параметры:**

```yaml
CONFIG_DIR: core/b1 
ARTIFACT_TYPE: PIPELINE_AT  
ARTIFACT_VERSION: release/D-01.038.172-11404 # ПРИМЕР 
PARAMS: MIGRATION
```

**Результат:**

+  В репозитории AT в области AT в ветку по названию релиза загружен код из ветки `release/D-01.038.172-11404`

***

## 4. Работа со сценарием "PIPELINE_ORCH"

### 4.1. Миграция нового релиза пайплайна для Orchestration job

**Входные параметры:**

```yaml
CONFIG_DIR: core/b1 
ARTIFACT_TYPE: PIPELINE_ORCH 
ARTIFACT_VERSION: release_orch/D-01.001.001-01 # ПРИМЕР 
PARAMS: MIGRATION
```

**Результат:**

+  В репозитории пайплайна в ветку по названию релиза загружен код из ветки `release_orch/D-01.001.001-01`

***

## 5. Работа со сценарием "COMMON"

### 5.1. Миграция Common

**Входные параметры:**

```yaml
CONFIG_DIR : core/b1
ARTIFACT_TYPE : COMMON  
ARTIFACT_VERSION : D-01-001.00.313 # (ПРИМЕР) 
PARAMS : MIGRATION
```

**Результат:**

Произведена миграция дистрибутива common и репозитория common по базовым правилам (в случае, если в common дистрибутиве в корне отсутствует файл **___migration-rules.yml_**):

```yaml
# Правила применяются в порядке от первого к последнему
migrationRules:
  # Файлы игнорируются при миграции
  - type: ignore
    items:
      - "**/__*__/**"
      - "**/__topology-mapping.yml"
      - "**/__migration-rules.yml"
      - "pipeline.yml"
      - "installer/system/efs/config/definitions/**"
      - "installer/system/efs/config/global_parameters/**"
      - "**/README.md"
  # Файлы перезаписываются файлами из дистрибутива при миграции
  - type: rewrite
    items:
      - "**/ansible/sup2_common.json"
  # Файлы перезаписываются файлами из дистрибутива при миграции
  - type: createIfNotExists
    items:
      - "**/ansible/nginx.conf"
      - "**/ansible/files/**"
      - "**/ansible/UTIL_SECURE/inventory"
      - "**/ansible/globalInventory"
      - "**/blackList.conf"
      - "**/jenkinsJobs.conf"
  # Файлы обрабатываются в исключительном порядке (нестандартная миграция) 
  - type: migrateConfTool
    items:
      - "installer/installer/system/efs/config/parameters/__migration.conf"
  # Миграция без удаления параметров из файлов (параметры из репозитория common не удаляются)
  - type: merge
    migratorOpts: "--never-delete '.*'"
    items:
      - "**/ansible/*.json"
      - "**/ansible/mq/*.json"
      - "**/ansible/kafka/*.json"
      - "**/ansible/kafka/*.yml"
      - "**/version.conf"
      - "**/multiClusters.json"
  # Стандартная миграция файлов
  - type: merge
    items:
      - "**/installer/system/efs/config/parameters/*.conf"
      - "**/installer/system/efs/config/parameters/*.y*ml"
      - "**/ansible/*conf.yml"
  - type: remove
    items: []
```

> При необходимости изменения функциональности миграции (например, если необходимо добавлять файлы на миграцию или не мигрировать какие-то файлы), можно создать файл **___migration-rules.yml_** в корне common дистрибутива.
После чего скопировать базовый сценарий миграции (представлен выше) и дополнить своими правилами.

**Использования extra директорий:**

Для использования миграции секторов на стендовом common необходимо заполнить `sector=true` и `sectorFilter=[нужные сектора]` в ***environment.json***. Подробнее см. [инструкцию по использованию extra директорий](../../documents/administration-guide/administration-scenarios-cdje.md)


### 5.2. Миграция subsystems

**Входные параметры:**

```yaml
CONFIG_DIR : core/b1
ARTIFACT_TYPE : COMMON  
ARTIFACT_VERSION : D-01-001.00.313 # ПРИМЕР
PARAMS : MIGRATION_SUBSYSTEMS
```

**Результат:**

В репозитории **common** появится следующий набор файлов (если указан **CONFIG_DIR**, то данные файлы будут расположены в соответствующей директории):
+ ***subsystems.json*** - список конфигураций приложения для Deploy job (если отсутствует, то создается, если есть, то миграция выполняется) - *миграция выполняется из релиза ветки service*.
+ ***subsystems_elk.json*** - список конфигураций приложения для ELK job (если отсутствует, то создается, если есть, то миграция выполняется) - *миграция выполняется из релиза ветки service*.
+ ***subsystems_spo.json*** - список конфигураций приложения для SPO job (если отсутствует, то создается, если есть, то миграция выполняется) - *миграция выполняется из релиза ветки service*.

**Алгоритм выбора subsystems:**

Для наглядности, ***subsystemFile*** → как итоговый файл **subsystems**.

Если `config_dir="efk/b1"`.

1. Cкрипт проверяет наличие параметра **confdirToSubsystemsMapping** в ***environmen.json*** в ветке *service* — определение соответствия (mapping) subsystems с блоками **CONFIG_DIR_LIST**

    Например, данный список заполнен следующим образом: `confdirToSubsystemsMapping: {"efk": "_ukofl_efk.json", "sbolpro": "_sbolpro.json"}` .

    В случае, если список найден, и запущенный блок для установки (**CONFIG_DIR**) равен `"efk"`, то в соответствии с определением соответствия (mapping) выбирается указанное окончание файла: `_ukofl_efk.json`.

    Итоговый файл на миграцию: **subsystemFile = subsystems_ukofl_efk.json**

2. В случае, если отсутствует файл ***subsystems_ukofl_efk.json*** и/или если не задан **confdirToSubsystemsMapping**, и в параметрах Jenkins Job задано, что `SUBSYSTEMS_JSON=subsystems_ukofl_special.json`

   Итоговый файл на миграцию: **subsystemFile = _subsystems_ukofl_special_.json**

3. Если отсутствует файл **subsystems_ukofl_special_.json** и/или не задан **SUBSYSTEMS_JSON** в параметрах Jenkins Job, то работает следующая логика: **subsystems_** + **CHANNEL = subsystems_ukofl.json**

   Итоговый файл на миграцию: **subsystemFile = subsystems_ukofl.json**

4. В случае, если ни один из вышеуказанных параметров не указан и/или ни один файл по указанным условиям не был выбран, то выбирается базовый файл ***subsystems.json***

   Итоговый файл на миграцию: **_subsystemFile_ = subsystems.json**

### 5.3. «Нежная» миграция Common

**Входные параметры:**

```yaml
CONFIG_DIR : core/b1
ARTIFACT_TYPE : COMMON  
ARTIFACT_VERSION : D-01-001.00.313 # ПРИМЕР
PARAMS : MIGRATION_COMMON_SOFT
```

**Результат:**

+ Аналогично стандартной миграции common, за исключением того, что изменения не сразу загружаются в ветку, а создается pull request (PR) с набором изменений, которые были произведены в результате миграции.  
  Таким образом, "нежная" миграция представляет собой механизм предварительной проверки сгенерированных миграцией изменений.  
  Для использования необходимо задать проверяющих в соответствующем **common** репозитории (в файле ***environment.json***), в поле:  `softMigrationReviewers: [  ]` .

> **⚠️ Внимание!** Для создания pull request используются реквизиты, прописанные в `credentials.UserPassCreds`. В случае, если возникают ошибки на этапе создания pull request, проверьте доступ для этих реквизитов.

***

## 6. Работа со сценарием "PIPELINE_SCHEDULER"

### 6.1. Миграция нового релиза пайплайна для Orchestration job

**Входные параметры:**

```yaml
CONFIG_DIR: core/b1 
ARTIFACT_TYPE: PIPELINE_SCHEDULER 
ARTIFACT_VERSION: release_orch/D-01.001.001-01 # ПРИМЕР 
PARAMS: MIGRATION
```

**Результат:**

+  В репозитории пайплайна в ветку по названию релиза загружен код из ветки `release_scheduler/D-01.001.001-01`

***

## 7. Работа со сценарием "PIPELINE_EXTENSIONS"

### 7.1. Миграция нового релиза точек расширения

**Входные параметры:**

```yaml
  CONFIG_DIR : core/b1 (ИЛИ ENVIR_BLOCKS=b1)  
  ARTIFACT_TYPE : PIPELINE_EXTENSIONS
  ARTIFACT_VERSION : release_extensions/D-01.01.001-001 # (ПРИМЕР)  
  PARAMS : MIGRATION
  ```

**Результат:**

1. В репозитории пайплайна:
    была создана ветка `release_extensions/D-01.01.001-001` .
2. Файл ***version.conf*** теперь содержит корректную версию пайплайна (`release_orch/D-01.038.172-11404`).
3. В репозитории **common** в корне – файл ***OrchJob.json*** миграция выполняется по следующим правилам:
    + Отсутствующие блоки добавляются.
    + Массив полностью перезаписывается.
    + Отсутствующие параметры добавляются, заполненные вручную не удаляются.
    
### Далее:

[**Экспертное использование**](service-job-expert.md)
