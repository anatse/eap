# Использование компонента Deploy tools (CDJE)

```{uml}
@startuml

left to right direction
'top to bottom direction

actor "Оператор сервиса" as Arrows

usecase "Обновление инструментов развертывания" as A
usecase "Развертывание сервиса" as B
usecase "Диагностика ошибок развертывания" as C
usecase "Настройка параметров сервиса" as D
usecase "Настройка параметров стенда" as E

Arrows --> A
Arrows --> B
Arrows --> C
Arrows --> D
Arrows --> E

@enduml
```

Варианты использования CDJE оператором, показанные на Диаграмме вариантов использования, реализованы в виде двух Jenkins job: **Deploy job** и **Service job**.

Соответствие вариантов использования реализующим их Jenkins job показано в таблице:

| Вариант использования | Реализующий Jenkins job |
|-----------------------|-----------------|
| Диагностика ошибок развертывания | Deploy job |
| Запуск развертывания | Service job |
| Настройка параметров | Service job + Deploy job |
| Обновление инструментов развертывания | Service job |
| Настройка параметров стенда | Service job + Deploy job |

## Использование Deploy job

**Deploy job** осуществляет:

* развертывание приложения на сервера WebSphere;
* развертывание в OSE;
* импорт параметров приложений;
* обновление конфигурации инфраструктуры;
* запуск job АФТ.

Описание сценариев **Deploy job**:

| Наименование сценария (playbook)                                       | Назначение | Входные параметры: <br> Глобальные настройки (common репозиторий) | Входные параметры: <br> Настройки в приложении (репозиторий приложения/дистрибутив) | Результаты выполнения                                                                                                                                                                                                                                                           |
|------------------------------------------------------------------------| --- | --- | --- |---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| DB_UPDATE                                                              | Запуск Liquibase скриптов для применения изменений в БД | `sqlReport:"true"/"false"` <br> или <br> `useFpVerification:"true"/"false"` | Дистрибутив должен содержать: <br> ◦ **..\package\db\<директория с архивом>** <br> ◦ ***distrib.yml*** → секция **dbscripts** — в ней указан путь до архива file: `package/db/data-dictionary-db-app.zip` (если имя дистрибутива в приложении будет изменено, но не обновлено в указанном пути будет выведена ошибка) и указан **url** до базы, используя переменные: `jdbc:oracle:thin@{{EFS_DB_HOST}}:{{EFS_DB_PORT}}:{{EFS_DB_NAME}}`; <br> ◦ ***secret.yml*** → содержащий нужные пароли. | 3 варианта развертывания на БД: <br> 1. Через приложение верификации - **useFpVerification:"true"** ; <br> 2. **Dry run** (генерация SQL отчетов - DryRun) – требует включенного параметра `sqlReport:"true"` ; <br> 3. Обычная прокатка на базу.                                            |
| NGINX_DEPLOY                                                           | Установка PL-компонентов приложения на группы серверов **nginx/nginx_ui**. Обычно используется для развертывания статики. | Не требуется | Статика nginx <br> `package\pl\` <br> ***distrib.yml*** → секция *nginx_files* <br> ***locations.conf*** <br> ***upstreams.conf*** <br> Формат заполнения *distrib.yml* <br> Обновление конфигурации нескольких nginx (для nginx_ii, nginx_ui,nginx_mm) | На сервера из группы nginx_ui будет скопирована статика из дистрибутива.                                                                                                                                                                                                        |
| NGINX_II_DEPLOY/NGINX_MM_DEPLOY/ <br> NGINX_EX_DEPLOY/NGINX_BH_DEPLOY/ | Установка маршрутов на NGINX IAG <br> nginx_ii/nginx_mm/nginx_ex/nginx_bh                                         | `iag:"true"` | ***distrib.yml*** <br> `package\conf\global\iag\` <br> `package\conf\iag\` <br> `package\conf\limits` <br> *nginx-iag-routing.json.j2* <br> *nginx-iag-service.json.j2* <br> *nginx-iag-nodes.json.j2* <br> *nginx-iag-limits.fact* | На сервера NGINX IAG будут настроены маршруты.                                                                                                                                                                                                                                  |
| API_MANAGER_UPLOAD                                                     | Выгрузка в API менеджер. | Не требуется | `package/conf/imports/apiManager/*`  | Выгрузка данных в API Manager.                                                                                                                                                                                                                                               |
| WMQ_UPDATE_FP                                                          | Создание/обновление объектов WebSphere MQ  | Не требуется  | `package\conf\config\parameters\mq_fp.<fp_name>.conf` <br> `package\conf\config\definitions\mq_fp.<fp_name>.json`  | На серверах MQ созданы очереди.                                                                                                                                                                                                                                                 |
| KAFKA_UPDATE_FP                                                        | Создание/обновление объектов Kafka | Не требуется | `package\conf\config\parameters\kafka_fp.<fp_name>.conf` <br> `package\conf\config\definitions\kafka_fp.<fp_name>.json`  | На серверах Kafka созданы очереди.                                                                                                                                                                                                                                              |
| WAS_STOP_SERVER                                                        | Остановка сервера WebSphere AS | Не требуется | ***distrib.yml***, секции: *applications.deploy_group* | Миграция файлов для job автотестирования                                                                                                                                                                                                                                        |
| WAS_CLEAR_TEMP                                                         | Удаление временных файлов WebSphere AS  | Не требуется  | ***distrib.yml***, секции: *applications.deploy_group* | На серверах WAS будут очищены директории _temp_, _config/temp_.                                                                                                                                                                                                                |
| WAS_FPI_COMMON                                                         | Настройка общих параметров WebSphere AS | Не требуется  | ***distrib.yml***, секции: *applications.config_fp_name* <br> `package\conf\config\parameters\websphere.<fp_name>.conf` <br> `package\conf\config\definitions\websphere.<fp_name>.json` | На сервера WAS будут настроены общие настройки (jvm и т.п.).                                                                                                                                                                                                                     |
| WAS_FPI_INSTALL                                                        | Настройка ресурсов приложения на WebSphere AS | Не требуется | ***distrib.yml***, секции: `applications.config_fp_name` <br><br> `package\conf\config\parameters\<fp_name>.conf` <br> `package\conf\config\definitions\<fp_name>.json` | На сервера WAS будут настроены ресурсы для приложения (datasource, wm CF и т.п.).                                                                                                                                                                                                       |
| WAS_FPI_DEPLOY                                                         | Установка BH-компонентов приложения на WebSphere AS | Не требуется | `package\bh\` <br> ***distrib.yml***, секция *applications*  | На серверах WAS будут установлены приложения из дистрибутива.                                                                                                                                                                                                                   |
| WAS_START_SERVER                                                       | Запуск сервера WebSphere AS | Не требуется | ***distrib.yml***, секция *applications.deploy_group* | Запуск серверов WAS                                                                                                                                                                                                                                                             |
| WAS_SMOKE                                                              | Запуск smoke тестов | `"testsJob": "http://<Jenkins>.ru/job"` | ***distrib.yml***, секции: <br> *applications.contextRoot* <br> или <br> *smoke_checks* | На серверах WAS будут выполнены smoke тестов из дистрибутива (будут выполнены запросы на REST и поиск по паттернам `FAIL/OK`).                                                                                                                                                  |
| WAS_RUN_AUTOTEST                                                       | Запуск АФТ API | ***distrib.yml*** |  Не требуется | Запуск Job автотестирование (UI).                                                                                                                                                                                                                                               |
| WAS_RUN_UI_AUTOTEST                                                    | Запуск АФТ UI | Не требуется | Не требуется | Запуск Job автотестирование                                                                                                                                                                                                                                                     |
| MIGRATION_FP_CONF                                                      | Миграция конфигурационных файлов приложения | Не требуется| Не требуются | Миграция конфигурационных файлов дистрибутива приложения в репозиторий приложения. <br> 1. Миграция ***version.conf*** (заполнение *version.conf*) в части скриптов. <br> 2. Миграция ветки `limits` (файла *nginx-iag-limits.fact*). <br> 3. Миграция конфигурационных файлов дистрибутива приложения. |
| MIGRATION_AFT_CONF                                                     | Миграция тестовых данных приложения и настроек АФТ | Не требуется | Не требуется | Миграция тестовых данных приложения и настроек АФТ.                                                                                                                                                                                                                                     |
| FP_CONF_CHECK                                                          | Проверка конфигурационных файлов приложения | Не требуется | Не требуются | `fp_conf_check` , проверка конфигурации дистрибутива приложения <br><br> При включенном параметре `sqlReport:"true"` происходит генерация отчета *liquibase* для последующей прокатки сценария (playbook) **DB_UPDATE**.                                                                |
| NGINX_EAG_UPLOAD                                                       | Выгрузка в Реестр сервисов | Не требуется | Не требуется | Выгрузка в Реестр сервисов.                                                                                                                                                                                                                                                  |
| OPENSHIFT_CHECK                                                        | Проверка доступности установки в OpenShift  | Не требуется | Не требуется | Проверка доступности установки в OpenShift.                                                                                                                                                                                                                                     |
| OPENSHIFT_UPDATE_REPLICAS                                              | Изменение установленного количества реплик в OpenShift  | Не требуется |  Не требуется  | Изменение установленного количества реплик в OpenShift.                                                                                                                                                                                                                         |
| OPENSHIFT_INGRESS_EGRESS_DEPLOY                                        | Установка ingress/egress в OpenShift | Не требуется |   Не требуется | Установка ingress/egress в OpenShift.                                                                                                                                                                                                                                           |
| DEBUG                                                                  | Режим Debug для Jenkins job | Не требуются | Не требуются | Расширенный вывод лог-файлов Ansible прокатки Jenkins job.                                                                                                                                                                                                                           |

:::{important}
Нельзя запускать одновременно несколько типов развертывания (WAS + OSE, VM + WAS и т.д.). В моменте можно выполнить развертывание только на одну инфраструктуру.
:::

## Использование Service job

**Service job** осуществляет миграцию кодовой базы пайплайна на стенд и общих параметров Common репозитория на стенд.

Описание сценариев **Service job**:

1. **MERGE** — миграция кода/библиотек пайплайна, Scheduler, а также миграция файла environment_\<segment\>.json / миграция общих настроек среды / миграция кода / библиотек пайплайна автотестов.

2. **MIGRATION_SUBSYSTEMS** — миграция файла subsystems_\<segment\>.json.

3. **JOBS_RECONF_ALL** — реконфигурация нескольких экземпляров Jenkins job.

4. **WAS_FPI_UTIL_JOB_CONF** — реконфигурация Jenkins job.

5. **MERGE_COMMON_REPO** — схлопывание (миграция) блочных репозиториев в общий.

6. **SOFT_COMMON_MIGRATION** — аналогично стандартной миграции Common, за исключением того, что изменения не сразу переносятся в ветку, а создается **Pull Request** с набором изменений, которые были произведены в результате миграции.

## Правила эксплуатации

В составе программного компонента CDJE не встроены механизмы защиты данных и обеспечения информационной безопасности. Эксплуатация платформенных механизмов безопасности должна осуществляться в соответствии с их документацией. Специальных требований к эксплуатации не предъявляется.

Сведения по форматам загрузки/выгрузки данных приведены в разделе [Универсальный загрузчик](../CDJE-pipeline-guides/universal-loader.md).

## Реконфигурация Jenkins Job

**Реконфигурация** — это специальный режим выполнения Jenkins job, предназначенный для пересоздания параметров запуска на основе обновленной конфигурации.

Для запуска реконфигурации необходимо запустить соответствующий Jenkins job **без параметров**.

Режим реконфигурации поддерживается для всех типов Jenkins job. В процессе выполнения в логах будет отображаться информация о ходе реконфигурации.

Реконфигурацию следует запускать каждый раз после внесения изменений в следующие элементы конфигурации (если эти изменения влияют на состав или значения параметров запуска):
- файл `environment.json`
- файл `subsystems.json`
- блок `property content` в настройках Jenkins job

Пример: изменение поля `playbooks_fpi` в `environment.json`, определяющего доступный список сценариев, отображаемых в параметре `PARAMS`.

### Управление реконфигурацией

Для управления поведением реконфигурации предусмотрены следующие параметры:
- `enableUIFilters` (`true` / `false`)
- `disableJenkinsArtifactVersionUI` (`true` / `false`)

#### `enableUIFilters`

Добавляет возможность фильтрации значений в полях `SUBSYSTEM` и `DISTRIB_VERSION` (работает только для `Deploy job`).  
Параметр задается в файле `environment.json`.

**Пример интерфейса с фильтрацией:**

![Поля с фильтрацией](./resources/reconfiguration_filtered_fields.png)


#### `disableJenkinsArtifactVersionUI`

При включении (`disableJenkinsArtifactVersionUI`(`true`)) заменяет динамически заполняемые поля, использующие авторизацию (например, `DISTRIB_VERSION`, которое отправляет запрос для получения списка версий),
на обычные текстовые поля.  
В этом режиме пользователю необходимо вручную заполнить значения. Это может быть полезно, когда нужно скрыть из соответствующих полей настроек job зашифрованные авторизационные данные.  
Поддерживается всеми типами Jenkins job. Параметр может быть определен в:
- environment.json
- `property content` Jenkins job

*Использование этого поля накладывает некоторые ограничения:*

- Поле с выбором ветки репозитория конфигурации подсистемы в секции `PARAMS` ориентируется на два поля:
  - **platform** в `environment.json` (если секция заполнена не будет, то будет предложено текстовое поле для ввода ветки);
  - **repositoryBranches** в `subsystems.json`, если значение поля "iag" в environment.json при этом `false`.  
  В связи с тем, что запрос к репозиторию не отправляется - маппинг
  с релизом платформы производиться не будет.

Фильтрация по DoR-флагам для поля `DISTRIB_VERSION` на этапе выбора версии дистрибутива производиться не будет.

**Пример интерфейса с текстовым вводом:**

![Поле с ручным вводом](./resources/reconfiguration_text_input.png)

<!-- start-cdje-custom-fields -->

## Расширение интерфейса пользовательскими полями

Для расширения пользовательских процессов в рамках конвейера развертывания (Deploy Job) доступна возможность добавления
кастомных элементов управления в интерфейс Jenkins.

:::{warning}
Механизм создания пользовательских полей поддерживается **только для Deploy Job**.
:::

### Конфигурация пользовательского интерфейса

1. Создайте файл `jenkins_ui_deploy.yml` в корневой директории репозитория.
2. В созданном файле определите переменную `fields_end`, содержащую список пользовательских полей.

Пример содержимого файла `jenkins_ui_deploy.yml`:

<!-- start-jenkins-ui-deploy-yml -->

```yaml
fields_end:
  - name: EXTRA_HIDDEN_ENV
    class: DynamicReferenceParameter
    choiceType: 'ET_FORMATTED_HIDDEN_HTML'
    script: |
      return ''
    description: Скрытое поле для внешнего управления через API или rebuild
    
  - name: DB_TAG_ROLLBACK
    class: String
    defaultValue: 'not_found'
    description: Кастомное поле установления тега отката БД
    
  - name: MULTILINE_PARAM
    class: Text
    defaultValue: ''
    description: Кастомное поле для установления многострочного параметра

  - name: "SOWA_PROFILE_SELECT"
    class: "DynamicReferenceParameter"
    script: |
      if (PARAMS.split(',').contains('SOWA_DEPLOY')){
          def selected = false
          def sowa_profile= ['temp', 'profile_1', 'profile_2']

              def html = """
                  <html>
                      <head>
                          <meta charset="windows-1251">
                      </head>
                      <body>
                          <div>
                              <p style="display: inline-block;">
                                  <select multiple id="version" name="value">
                          """
              sowa_profile.each { c ->
                if (selected) {
                    html += """<option value='${c}'>${c}</option>"""
                } else {
                    html += """<option value='${c}' selected>${c}</option>"""
                    selected = true
                }
              }


              html += """         </select>
                              </p>
                          </div>
                      </body>
                  </html>
              """
              return html


      } else {
        return "Stage SOWA_DEPLOY не выбран"
      }

    description: 'Выберите профиль для этапа SOWA_DEPLOY'
    referencedParameters: 'PARAMS'
    error: "return ''"
```

**Результат отображения:**

![Пример отображения пользовательских полей](../user-guide/resources/cdje_jenkins_ui.png)

<!-- end-jenkins-ui-deploy-yml -->

:::{warning}
Поле `EXTRA_HIDDEN_ENV` не отображается в интерфейсе. Доступ к его значению возможен только при перезапуске задачи (rebuild) или через API Jenkins.
:::

### Поддерживаемые классы параметров

Для создания пользовательских полей доступны следующие классы:

* [DynamicReferenceParameter](#dynamicreferenceparameter);
* [Choice](#choice);
* [ChoiceParameter](#choiceparameter);
* [CascadeChoiceParameter](#cascadechoiceparameter).
* [Text](#text-и-string);
* [String](#text-и-string).

#### DynamicReferenceParameter

Класс из плагина **Active Choices**, позволяющий динамически формировать HTML-содержимое на основе значений других параметров. Не возвращает значение напрямую, используется как вспомогательный элемент интерфейса.

##### Поля для заполнения

| Поле                   | Описание                                                             |
| ---------------------- | -------------------------------------------------------------------- |
| `name`                 | Имя параметра (должно быть уникальным)                               |
| `script`               | Groovy-скрипт, возвращающий HTML-страницу или сообщение              |
| `description`          | Описание назначения параметра                                        |
| `choiceType`           | Тип отображаемого содержимого (например, `ET_FORMATTED_HIDDEN_HTML`) |
| `referencedParameters` | Список параметров, при изменении которых выполняется скрипт          |
| `error`                | Скрипт, выполняемый при ошибке в основном `script`                   |

##### Пример: динамический выбор профиля SOWA

```yaml
  - name: "SOWA_PROFILE_SELECT"
    class: "DynamicReferenceParameter"
    script: |
      if (PARAMS.split(',').contains('SOWA_DEPLOY')){
          def selected = false
          def sowa_profile= ['temp', 'profile_1', 'profile_2']

              def html = """
                  <html>
                      <head>
                          <meta charset="windows-1251">
                      </head>
                      <body>
                          <div>
                              <p style="display: inline-block;">
                                  <select multiple id="version" name="value">
                          """
              sowa_profile.each { c ->
                if (selected) {
                    html += """<option value='${c}'>${c}</option>"""
                } else {
                    html += """<option value='${c}' selected>${c}</option>"""
                    selected = true
                }
              }


              html += """         </select>
                              </p>
                          </div>
                      </body>
                  </html>
              """
              return html


      } else {
        return "Stage SOWA_DEPLOY не выбран"
      }

    description: 'Поле выбора профиля для этапа SOWA_DEPLOY:'
    referencedParameters: 'PARAMS'
    error: "return ''"
    
  - name: "SOWA_GROUP_SELECT"
    class: "DynamicReferenceParameter"
    script: |
      def sowa_map = [
            "core/b2" : [
        
              "<FP_name_ЗАПОЛНИТЬ>" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_1" : ['sowa', 'sowa_two'] ,
        
              "FP_name_ЗАПОЛНИТЬ_2" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_3" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_N" : [] ,
        
            ],
        
            "core/b3_2" : [
        
              "FP_name_ЗАПОЛНИТЬ" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_1" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_2" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_3" : [] ,
        
              "FP_name_ЗАПОЛНИТЬ_N" : [] ,
        
            ],
        
          ]
        
            if (PARAMS.split(',').contains('SOWA_DEPLOY')){
            def selected = false
            def sowa_hosts=sowa_map.get(CONFIG_DIR).get(SUBSYSTEM)
            if (sowa_hosts.size() == 0) {
            return "Нет хостов для выбранного профиля"
            }
        
            if (sowa_hosts.size() == 1 && sowa_hosts[0] == '')  {
            return "Нет хостов для выбранного профиля"
            }
        
            def html = """
            <html>
            <head>
            <meta charset="windows-1251">
            </head>
            <body>
            <div>
          <p style="display: inline-block;">
            <select multiple id="version" name="value">
            """
                sowa_hosts.each { c ->
                  if (selected) {
                      html += """<option value='${c}'>${c}</option>"""
          } else {
            html += """<option value='${c}' selected>${c}</option>"""
            selected = true
          }
          }
        
        
            html += """         </select>
            </p>
            </div>
            </body>
            </html>
            """
                return html
        
        
        } else {
          return "Stage SOWA_DEPLOY не выбран"
          }

```

#### Choice

Параметр, представляющий статический список для выбора значения.

##### Поля конфигурации

| Поле           | Описание                                                                                             |
| -------------- | ---------------------------------------------------------------------------------------------------- |
| `name`         | Уникальное имя параметра                                                                             |
| `choices`      | Список строковых значений для отображения                                                            |
| `description`  | Описание назначения параметра                                                                        |
| `defaultValue` | Значение по умолчанию (опционально). Указанное значение должно также присутствовать в поле `choices` |

##### Пример: выбор версии JDK

```yaml
    - name: JDK_VERSION
      choice: ['1.8', '11']
      description: "Выберите версию JDK"
```

#### `ChoiceParameter`

Класс из плагина **Active Choices**, позволяющий динамически генерировать список выбора с помощью Groovy-скрипта. Возвращает значение, используемое в конвейере.

##### Поля конфигурации

| Поле          | Описание                                                      |
| ------------- | ------------------------------------------------------------- |
| `name`        | Имя параметра                                                 |
| `script`      | Groovy-скрипт, возвращающий список строк                      |
| `description` | Описание параметра                                            |
| `choiceType`  | Тип отображения (`PT_SINGLE_SELECT`, `PT_MULTI_SELECT` и др.) |
| `error`       | Обработчик ошибок (возвращает резервное значение)             |

##### Пример: выбор окружения

```yaml
    - name: "Environment"
      class: "ChoiceParameter"
      script: "return [\"Select:selected\", \"DEV\", \"TEST\", \"STAGE\", \"PROD\"]"
      description: 'Выберите окружение:'
      choiceType: 'PT_SINGLE_SELECT'
      error: "return ''"
```

#### `CascadeChoiceParameter`

Параметр с динамическим списком, зависящим от значений других параметров. Используется для создания каскадных выпадающих списков.

##### Поля конфигурации

| Поле                   | Описание                                                                |
| ---------------------- | ----------------------------------------------------------------------- |
| `name`                 | Имя параметра                                                           |
| `script`               | Groovy-скрипт, возвращающий список значений на основе других параметров |
| `referencedParameters` | Имена параметров, от которых зависит выбор                              |
| `choiceType`           | Тип отображения                                                         |
| `error`                | Обработчик ошибок                                                       |

##### Пример: выбор хоста в зависимости от окружения

```yaml
    - name: "Environment"
      class: "ChoiceParameter"
      script: "return [\"Select:selected\", \"DEV\", \"TEST\", \"STAGE\", \"PROD\"]"
      description: 'Выберите окружение:'
      choiceType: 'PT_SINGLE_SELECT'
      error: "return ''"

    - name: "HOST"
      choiceType: 'PT_SINGLE_SELECT'
      class: "CascadeChoiceParameter"
      referencedParameters: 'Environment'
      script: |
        // Static content examples. These lists can be generated dynamically as an alternative.
        List devList  = ["Select:selected", "dev1", "dev2"]
        List testList  = ["Select:selected", "test1", "test2", "test3"]
        List stageList = ["Select:selected", "stage1"]
        List prodList  = ["Select:selected", "prod1", "prod2", "prod3", "prod4"]
        
        List default_item = ["None"]
        
        if (Environment == 'DEV') {
          return devList
        } else if (Environment == 'TEST') {
          return testList
        } else if (Environment == 'STAGE') {
          return stageList
        } else if (Environment == 'PROD') {
          return prodList
        } else {
          return default_item
        }
```

**Результат отображения:**

![Каскадный выбор параметров](resources/CascadeChoiceParameter.png)

#### `Text` и `String`

Простые типы для ввода текстовых значений:
- `String` — однострочное поле ввода.
- `Text` — многострочное текстовое поле (аналог `<textarea>`).

##### Общие поля

| Поле           | Описание                                                                             |
| -------------- | ------------------------------------------------------------------------------------ |
| `name`         | Имя параметра                                                                        |
| `defaultValue` | Значение, которое будет отображаться в поле по умолчанию                             |
| `description`  | Описание параметра, которое будет отображаться для пользователя под именем параметра |

##### Пример

```yaml
  - name: ROLLBACK_TAG
    class: String
    defaultValue: 'not_found'
    description: Кастомное поле для установления тега отката БД
    
  - name: MULTILINE_PARAM
    class: Text
    defaultValue: ''
    description: Кастомное поле для установления многострочного параметра
```

### Использование пользовательских полей в Platform V DevOps Tool (DOT)

Значения пользовательских полей доступны в шаблонах Ansible через переменные окружения.

#### Доступ к значению параметра

```jinja
 {{ lookup('env','ROLLBACK_TAG') }} 
```

#### Использование в точке расширения (DOT)

```yaml
parameters:
  LIQ_CUSTOM_TAG: "{{ lookup('env','ROLLBACK_TAG',default='not_found') }}"
```

<!-- end-cdje-custom-fields -->
