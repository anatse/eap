# Установка

Предусмотрены следующие инструменты развертывания:

* **Service job** — Jenkins job обновления (первичная загрузка кода Deploy на полигон, обновление кода Deploy job при выпуске новых релизов Deploy job);

* **Deploy job** — Jenkins job развертывания дистрибутивов.

Данная инструкция описана для создания одного экземпляра набора Jenkins job. На каждый фрагмент контура платформы создается отдельный набор job.

## Создание Service job

:::{attention}
По умолчанию Jenkins job поддерживает работу с Bitbucket. Для работы с такими системами контроля версий, как Gitlab или Platform V Works::SourceControl, дополнительно ознакомьтесь с инструкцией 
[Дополнительная настройка SCM](../../../../documents/installation-guide/scm-configure.md).
:::

**Service job** предназначен для миграции кодовой базы пайплайна и общих параметров (common) из дистрибутива
**common** на стенд.

В инсталляции Jenkins создайте новый Item с типом `pipeline` и произвольным названием (например, Service):

1. Нажмите на кнопку **New Item** ;
2. Выберите тип **Pipeline**.
3. Настройки секции **General**:

   Необходимо выбрать: `Pipeline script from SCM` → `SCM` → `Git`.
   ![](./resources/image2021-6-8_14-49-5.png)

   **`Параметры:`**

      * **Repository URL**: `SSH адрес релизного репозитория из п. 4 раздела "Подготовка окружения компонента Deploy tools (CDJE)" -> Настройка стенда (monosolution_pipeline.git)`
      * **Credentials**: `SSH with private key`
      * **Branch Specifier**: service
      * **Script Path**: deploy-fpi-service.groovy

4. Настройки секции **Property Content**:

   Необходимо выбрать: `General` –> `Prepare an environment for the run` –> `Property Content`
   ![](./resources/image2021-6-8_14-49-50.png)

   **`Параметры:`**

   + **ENVIR**=mmv — наименование стенда (условное название стенда, например mmv или ift — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда");

   + **NODE**=Linux_Default — Агент Jenkins, на котором будет произведен запуск (приведен пример значения);

   + **CONFIG_DIR_LIST**=main:main - блок стенда (наименование папки с конфигурациями, которая будет создана в репозитории common), main — директория конфигурации стенда, директория конфигурации в общем случае может быть только одна;

   + **CHANNEL**=monosolution — используется для идентификации принадлежности к продукту (приведен пример значения — значение должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда");

   + **GIT_URL**=ssh://<SCM_address>/exampleProjectName — проектная область стенда в SCM системе

   + **SCM_RELEASE_REPO_REPOSITORY_NAME**=DeployTools_pipeline — наименование репозитория релизов пайплайна (приведен пример значения - значение — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")

   * **gitBaseUrl**=<адрес SCM системы релизного репозитория> - используется для переопределения базового адреса SCM системы релизного репозитория, при необходимости указания конкретного адреса вместо генерируемого из SSH-ссылки для случаев, где SSH-адрес не совпадает с HTTPS-адресом (например, используются различные порты/вложенности и тд.).

   > В случае, если необходима конфигурация, отличная от созданной по умолчанию, например, с
   иными адресами Nexus, откуда будет взят дистрибутив **common** и дистрибутив **migration**, или иным
   > набором функциональных возможностей и пр., потребуется произвести дополнительную настройку в
   > соответствии с информацией на данной странице.

5. Сохраните настройки и выполните реконфигурацию Jenkins job — запуск Service job без параметров. Это приведет к автоматической настройке Service job и отображения параметров на странице "Собрать с параметрами" Jenkins.

6. Чтобы убедиться, что реконфигурация выполнена успешно, попробуйте вновь открыть вкладку для запуска Service job. Должен отобразиться следующий список параметров, при помощи которых осуществляется управление Service job:
   + SERVICE_VERSION - версия Service job, запуск необходимо производить на релизе service, он содержит все последние доработки (при неработоспособности данной версии, необходимо выбрать service_stable)
   + CONFIG_DIR - директория конфигурации в которую будет произведена миграция / установка релиза
   + ARTIFACT_TYPE - тип обновляемого артефакта
   + ARTIFACT_VERSION - версия, до которой необходимо обновить компонент
   + PARAMS - сценарии использования, подробнее в разделе Выполнение последовательной миграции pipeline, subsystems, common.

### Сценарии использования Service job

1. `PIPELINE`:
    + **MIGRATION** — миграция кода/библиотек pipeline, а так же миграция основного файла конфигураций на стенд (environment_{segment}.json);
    + **MIGRATE_DEPLOY_SCRIPTS** — миграция скриптов запуска для Jenkins job;
    + **JOBS_RECONF_ALL** — реконфигурация Jenkins job, указанных в файле _JenkinsJobs.conf_.

2. `COMMON`:
    + **MIGRATION** — миграция файлов из дистрибутива common в репозиторий common;
    + **MIGRATION_SUBSYSTEMS** — миграция файлов конфигураций устанавливаемых компонентов `subsystems_<segment>.json`;
    + **SOFT_COMMON_MIGRATION** - "нежная" миграция конфигураций репозитория common через pull request (для данного сценария необходимо задать ревьюверов в environment.json в поле `softMigrationReviewers: []`);
    + **UPDATE_PLATFORM_CONF** - импорт параметров платформы в канальный сектор (необходима предварительная настройка environment.json);
    + **MERGE_COMMON_REPO** - миграция репозиториев common;
    + **MIGRATION_CONFIGURATION** - миграция конфигурации (environment.json).
   > В случае первичной (чистовой) установки компонента необходимо вручную добавить файл конфигурации environment.json в корень настраиваемой директории конфигураций репозитория common (CONFIG_DIR).
   > В секции `_default` в environment.json не должно быть "!".

3. `PIPELINE_AT`:
    + **MIGRATION** — миграция кода/библиотек пайплайна AT job (job автотестов).

4. `PIPELINE_ORCH`:
    + **MIGRATION** — миграция кода/библиотек пайплайна ORCH job (job оркестрации).

5. `PIPELINE_SCHEDULER`:
    + **MIGRATION** — миграция кода/библиотек `pipeline scheduler` (AutoInstaller job).

6. `PIPELINE_EXTENSIONS`:
    + **MIGRATION** — миграция кода/библиотек `pipeline extensions` (точки расширения для пайплайна).

## Выполнение последовательной миграции pipeline, subsystems, common

1. **Pipeline:**

   Запустите **Service job** со следующими параметрами для **обновления** версии пайплайна:

   **`Входные параметры:`**

   + **CONFIG_DIR** : `main` (main — директория, в которой будет размещен репозиторий)
   + **ARTIFACT_TYPE** : `PIPELINE`
   + **ARTIFACT_VERSION** : `release/D-01.038.172-11404` _(например)_
   + **PARAMS** : `MIGRATION`, `MIGRATE_DEPLOY_SCRIPTS`

   > Поле `SERVICE_VERSION` предназначено для выбора версии Service job, при помощи которой будут производиться миграции.
   > В общем случае нет необходимости в изменении значения SERVICE_VERSION, так как по умолчанию это всегда самая последняя версия Service job.
   > Изменение значения данного параметра необходимо только при невозможности использовать последнюю версию (из-за неработоспособности кода последней версии).
   > В таком случае в списке SERVICE_VERSION необходимо выбрать более раннюю версию, переданную в прошлом составе Platform V DevOps Tools (DOT), и производить требуемые запуски уже с выбранной версией.

   **`Результат:`**

   Репозиторий **common** содержит в заданной директории **CONFIG_DIR** набор файлов:

   * *environment.json* — основной конфигурационный файл пайплайна (создается, если ранее отсутствовал, или перезаписывается при помощи _environment.json_ из релиза).

   * *version.conf* — версии пайплайна, common, scripts (создается, если ранее перезаписывается, или перезаписывается).

   В репозитории пайплайна:

   * Ветка **master** обновлена до состояния service ветки, в которой хранятся загрузчик разделяемой библиотеки для всех Jenkins job развертывания (`deploy-fpi.\*.groovy`).

   * Создана ветка **release/D-01.038.172-11404** (номер ветки — это значение, которое было указано в **ARTIFACT_VERSION**).

   * Файл *version.conf* содержит корректную версию пайплайна (номер ветки — то значение, которое было указано в **ARTIFACT_VERSION**, например `release/D-01.038.172-11404`);

   * В файле *environment.json* обновлены секции: _default и секция по названию стенда (ENVIR в настройках Jenkins job).

2. **Subsystems:**

   Запустите **Service job** со следующими параметрами:

   **`Входные параметры:`**

   * **CONFIG_DIR** : `main`
   * **ARTIFACT_TYPE** : `COMMON`
   * **ARTIFACT_VERSION** : `D-01-001.00.313` _(например)_
   * **PARAMS** : `MIGRATION_SUBSYSTEMS`

   **`Результат:`**

   Репозиторий **common** содержит в заданной директории файлы:

   * *subsystems.json* — список конфигураций приложения для Deploy job (создается из релиза service ветки, если ранее отсутствовал, или перезаписывается);
   * *subsystems_elk.json* — список конфигураций приложения для ELK job (создается из релиза service ветки, если ранее отсутствовал, или перезаписывается);
   * *subsystems_spo.json* — список конфигураций приложения для SPO job (создается из релиза service ветки, если ранее отсутствовал, или перезаписывается).

3. **Common:**

   Запустите **Service job** со следующими параметрами:

   **`Входные параметры:`**

   * **CONFIG_DIR** : `main`
   * **ARTIFACT_TYPE** : `COMMON`
   * **ARTIFACT_VERSION** : `D-01-001.00.313` _(например)_
   * **PARAMS** : `MIGRATION`

   **`Результат:`**

   В репозитории **common** в директории main появятся папки **hosts**, **parameters** и
   **ansible**.

## Настройка глобальных параметров

> Используемое имя **monosolution** — это пример наименование репозитория выбранного в примерах ранее.

a) в репозитории **monosolution_common** откройте файл **environment.json** в директории конфигурации
`main` и переопределите параметры:

```json
{
   "efsReleaseRepo": "https://<bitbucket_projects_address>/<наименование проектной области из п. 1 раздела Подготовка окружения>/repos
   /monosolution_releases", // это пример, здесь необходимо указать ссылку на свой репозиторий с monosolution_releases
   "iag": "true",
   "openshiftMultiClusters": "true",
   "useMavenForDownload": "true",
   "openshiftRegistry": "http://<registry_address>/exampleProjectName/Channel"
   // это пример, здесь необходимо указать ссылку на свой проект в Kubernetes/OpenShift.
}
```

> С расширенным перечнем параметров настройки файла environment.json можно ознакомиться в разделе "Работа с файлом environment.json" документа "Руководство по системному администрированию".

b) в репозитории **monosolution_common** откройте файл **subsystems.json** и заполните параметры:

```json
{
   "__default":
    {   			        // Блок настроек по умолчанию.
      "classifier": "distrib",  	         // Классификатор дистрибутива приложения в хранилище Nexus
      "groupId": "Nexus_PROD",  	         // Group ID дистрибутива приложения в хранилище Nexus
      "packaging": "zip",  		         // Расширение файла с дистрибутивом приложения
      "strict": "false",  		            // Режим миграции настроек приложения (true - будут мигрировать только файлы,
                                          // начинающиеся на <fpi_name>, false - все конфигурационные файлы)
      "sqlReport": "false",
      "limit": 200,  				         // Ограничение кол-ва версий дистрибутива в меню Jenkins
      "deployType": "manual",  	         // Тип автоматического развертывания (parallel -
                                          // параллельный, consistently - последовательный)
      "fpType": "p69",  			         // Указываем тип приложения для фильтрации в job.
      "openshiftProject": "",
      "at": {  					         // Блок с реквизитами дистрибутива API-автотестов по умолчанию
         "groupId": "Nexus_PROD",  	      // Group ID дистрибутива API-автотестов
         "branch": "master",  		      // Ветка репозитория с настройками API-автотестов по умолчанию
         "classifier": "distrib",  	      // Классификатор дистрибутива API-автотестов по умолчанию
         "packaging": "zip"  		         // Расширение дистрибутива API-автотестов по умолчанию
      },
      "at_ui": {  				         // Блок с реквизитами дистрибутива UI-автотестов по умолчанию
      "groupId": "Nexus_PROD",  	         // Group ID дистрибутива UI-автотестов
      "branch": "master",  		         // Ветка репозитория с настройками UI-автотестов по умолчанию
      "classifier": "distrib",  	         // Классификатор дистрибутива UI-автотестов по умолчанию
      "packaging": "zip"  		         // Расширение дистрибутива UI-автотестов по умолчанию
      }
    },
    "INDICATOR":
    {
      "fpType": "bts",  				   // Указываем тип приложения для фильтрации в Jenkins job. 
                                       // Для выбора нескольких вариантов указываем в настройках job FP_TYPE_FILTER=bts, bfs
      "fpi_name": "indicator",  		   // Название приложения в AutoInstaller (AENG)
      "artifactId": "PVM_Indicator",
      "groupId": "Nexus_PROD.monosolution_new_main",
      "versionFilter": "D-01"
    }
}
```

> С расширенным перечнем параметров настройки файла subsystems.json можно ознакомиться в разделе "Работа с файлом subsystems.json" документа "Руководство по системному администрированию".

c) в репозитории **monosolution_common** откройте **installer/system/efs/config/parameters** файл ***_global.resources.conf*** и заполните параметры значениями host в соответствии с архитектурой развертываемого стенда или сделайте заглушки, например:

<!-- start-global-resources-conf -->

```
Пример с заглушками (dummy)
# mm — межмодульное взаимодействие
global.default.nlb_mm.host=dummy
# ii — интеграционное взаимодействие (для импорта)
global.default.nlb_ii.host=dummy
# bh — бизнес хаб
global.default.nlb_bh.host=dummy
```

```
Пример с хостами
# адрес балансировщика  без протокола и порта
# mm — межмодульное взаимодействие
global.default.nlb_mm.host=tkli-efs11692.<domain_address>
# ii — интеграционное взаимодействие (для импорта)
global.default.nlb_ii.host=tkli-efs11693.<domain_address>
# bh — бизнес хаб
global.default.nlb_bh.host=tkli-efs11695.<domain_address>
```

<!-- end-global-resources-conf -->

d) в репозитории **monosolution_common** откройте файл ***multiClusters.json*** и заполните параметры:

   **`Пример:`**

<!-- start-multiclusters-json -->

   ```json
   {
    "datacenters":
    {
      "megacod":
      {
         "openshiftCluster": "[https://<api_dev_address>](https://<api_dev_address>/)",   		// Адрес Kubernetes/OpenShift кластера 1
         "openshiftSATokenCred": "ose_token_cred_ift",  										            // Имя Jenkins credentials (тип — secret text), содержащего токен service учетной записи сервисного проекта Kubernetes/OpenShift кластера 1. Используется для доступа к API Kubernetes/OpenShift.
         "openshiftProjectName": "exampleProjectName-i-as-monosolution-solution",  					// Имя проекта в Kubernetes/OpenShift в кластере 1
         "openshiftAppsDomain": "[<sh1_dev_address>](http://<sh1_dev_address>/)",  				   // Суффикс домена для сервисов кластера. Значение этого параметра подставляется в параметр {{appsDomain}} в конфигурации развертывания Kubernetes/OpenShift в процессе развертывания.
         "openshiftWebConsole": "<https://<console_openshift_address>/k8s/cluster/projects>", 	// Ссылка на кластер Kubernetes/OpenShift для формирования корректной ссылки на проект в описании Deploy job
         "openshiftRoutersFQDN": [ "<...>" ]  												               // Fully qualified domain name или IP адрес роутера/ов Kubernetes/OpenShift.
      }
    }
   }
   ```

<!-- end-multiclusters-json -->

e) Отредактируйте файлы ***secret.yml*** (зашифрованный файл) и ***_password.conf*** (файлы размещены в
директории`/ansible`):
:::{warning}
Начиная с версии Platform V DevOps Tools (DOT) 1.7.3 файл _passwords.conf признан устаревшим. Вместо него используйте файл
pipeline_vault.conf/environment_vault.conf.
:::

   * ***secret.yml*** (пароли от БД/WAS/Шлюзы) — зависит от диаграммы развертывания разворачиваемого сервиса;
   * ***_password.conf*** (секреты для Kubernetes/OpenShift);

:::{note}
Все сведения и базовые настройки приводятся в документации на соответствующую СУБД.
:::

Шифрование данных конфигурационных файлов необходимо производить на сервере с установленными **openssl** и **ansible**.

Шифрование ***_passwords.conf*** производится следующими командами:

   * для шифрования используйте:
	`openssl enc -aes-256-cbc -md md5 -salt -in _passwords_d.conf -out _passwords.conf`

   * для расшифровывания используйте:
	`openssl enc -aes-256-cbc -md md5 -salt -in _passwords.conf -out _passwords_d.conf -d`

Шифрование ***secret.yml*** производится следующими командами:

   * для шифрования используйте:
	`ansible-vault encrypt secret.yml`

   * для расшифровывания используйте:
     `ansible-vault decrypt secret.yml`

:::{important}
При шифровании файлов будет запрошен пароль. Этот пароль необходимо придумать самостоятельно. Пароль по сложности,
длине, уникальности и периодичности замены должен соответствовать установленным в организации требованиям.
Пароль необходимо запомнить и добавить **credentials** с данным паролем в Jenkins (тип `secret text`).
ID данных credential требуется прописать в файле ***environment.json*** в разделе используемого стенда:
:::

* "ansible_vault_id": "encrypt_secret" — ID данных credential с паролем, которым был зашифрован файл ***secret.yml*** (
  ID может быть любым, здесь в значении параметра приведен пример);
* "openshiftOpsPasswordsCred": "encrypt_pass" — ID данных credential с паролем, которым зашифрован файл ***
  passwords.conf*** (ID может быть любым, здесь в значении параметра приведен пример).

f) Создайте для ТУЗ **credentials** в проектной области, в которой производится настройка job, следующих типов:

* *SSH Username with private key* в нем укажите приватный ключ + Passphrase (если есть) от ТУЗ;
* *Username with password* в нем укажите логин/пароль от ТУЗ.

Чтобы создать **credentials** для входа:

1) После миграции в файле появятся две секции: _default и секция по названию стенда (ENVIR в настройках
   Jenkins job).
2) В файле **_environment.json_** переопределите для нужной среды секцию credentials (скопируйте значение из блока **
   default**).
3) Для credentials SshKeyCreds и UserPassCreds переопределите Kubernetes/OpenShift, которые были созданы ранее (`SshKeyCreds = ID от
   Jenkins credentials SSH Username with private key`,` UserPassCreds = ID от Jenkins credentials Username with
   password`).

**`Пример:`**

```json
   "ift": {                               // Настройки среды "ift".
   "credentials": {                       // Настройки Credential ID
   "SshKeyCreds": "pipeline_git_ssh",     // Credential ID для доступа в репозитории Git с использованием ssh-ключей (ssh ключ)
   "UserPassCreds": "<...>",  	// Credential ID для доступа в хранилище Nexus с использованием base аутентификации (логин/пароль)
}
```

## Создание Deploy job

**Deploy job** предназначен для установки приложения на стенд.

:::{attention}
По умолчанию Jenkins job поддерживает работу с Bitbucket. Для работы с такими системами контроля версий, как Gitlab или Platform V Works::SourceControl, дополнительно ознакомьтесь с инструкцией
[Дополнительная настройка SCM](../../../../documents/installation-guide/scm-configure.md).
:::

В инсталляции Jenkins создайте Jenkins job с произвольным названием (например, Deploy):
1. Нажмите кнопку **New item** ;
2. Выберите тип **Pipeline**.
3. Настройки секции **General**:
   В области **Definition** выберите **Pipeline scripts from SCM** → в **SCM** выберите **Git** и заполните параметры:
   * **Repositories** — созданный ранее репозиторий `monosolution_pipeline` — репозиторий с кодовой базой релизов пайплайна _(см. раздел Подготовка окружения)_;
   * **Credentials** — созданный ранее *credentials Jenkins SshKeyCreds* _(см. раздел Подготовка окружения)_;
   * **Script Path** — `deploy-fpi.groovy`.

      ![](./resources/image2021-6-8_14-32-0.png)

      ![](./resources/image2021-6-8_14-42-37.png)

4. Настройки секции **Property Content**:
   Необходимо выбрать: `General` –> `Prepare an environment for the run` –> `Property Content`

   **`Параметры:`**

   * **NODE**=Linux_Default \|\| Kubernetes \|\| OpenShift (Jenkins slave, на которых будет выполняться операция развертывания);
   * **ENVIR**=mmv — наименование стенда (условное название стенда, например mmv или ift — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда");
   * **CONFIG_DIR_LIST**=main:main - блок стенда (наименование папки с конфигурациями, которая будет создана в репозитории common), main — директория конфигурации стенда, директория конфигурации в общем случае может быть только одна;
   * **CHANNEL**=monosolution (сегмент) — приведен пример значения (значение должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда");
   * **SCRIPTS_GIT_SSH_URL**=<SSH путь до репозитория Ansible-скриптов (см. пункт `1.` → раздела **Подготовка окружения**)>;

   ![](./resources/image2021-6-8_14-32-44.png)


5. Сохраните настройки и выполните реконфигурацию Jenkins job — запуск Service job без параметров.

> Настройка закончена. Можно выполнять установку приложения.

## Создание ELK job

**ELK job** предназначен для установки компонентов Elastic Search (далее ELK).

В инсталляции Jenkins создайте Jenkins job с произвольным названием (например, ELK):
1. Нажмите кнопку **New item** ;
2. Выберите тип **Pipeline**.
3. Настройки секции **General**:
   В области **Definition** выберите **Pipeline scripts from SCM** → в **SCM** выберите **Git** и заполните параметры:
   * **Repositories** — созданный ранее репозиторий `monosolution_pipeline` — репозиторий с кодовой базой релизов пайплайна _(см. раздел ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md))_;
   * **Credentials** — созданный ранее *credentials jenkins SshKeyCreds* _(см. раздел ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md))_;
   * **Script Path** — `deploy-fpi-elasticsearch.groovy`.

   ![](./resources/image2021-6-8_14-32-0.png)

4. Настройки секции **Property Content**:
   Необходимо выбрать: `General` –> `Prepare an environment for the run` –> `Property Content`

   **`Параметры:`**
   * **NODE**=Linux_Default \|\| Kubernetes \|\| OpenShift (Jenkins slave, на которых будет выполняться операция развертывания)
   * **ENVIR**=mmv — наименование стенда (условное название стенда, например mmv или ift — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **CONFIG_DIR_LIST**=main:main - блок стенда (наименование папки с конфигурациями, которая будет создана в репозитории common), main — директория конфигурации стенда, директория конфигурации в общем случае может быть только одна
   * **CHANNEL**=monosolution (сегмент) — приведен пример значения (значение должно совпадать с идентификатором репозиториев, созданных в п.3 раздела "Настройка стенда")
   * **SCRIPTS_GIT_SSH_URL**=<SSH путь до репозитория Ansible-скриптов DeployTools.scripts (см. раздел [Подготовка окружения](../../documents/installation-guide/preparing.md) -> Подготовка элементов развертывания)>.

   ![](./resources/image2021-6-8_14-32-44.png)

5. Сохраните настройки.
6. Добавьте файл subsystems_elk.json в репозиторий common.  Пример заполнения subsystems_elk.json:

<!-- start-subsystems-elk-json -->

   ```json
   {
      "__default": {},
      "EXAMPLE_FP": {
         "fpi_name": "<Символьный код используемой подсистемы>",
         "groupId": "<Group ID дистрибутива устанавливаемой подсистемы>",
         "artifactId": "<Artifact ID дистрибутива устанавливаемой подсистемы>",
         "version": "<Version Mask для дистрибутива устанавливаемой подсистемы>"
      }
   }
   ```

<!-- end-subsystems-elk-json -->

7. Выполните реконфигурацию Jenkins job — запуск Service job без параметров.

:::{tip}
Настройка закончена. Можно выполнять установку ELK компонентов.
:::

## Создание SPO job

**SPO job** предназначен для установки компонентов SPO (специальное программное обеспечение).

В инсталляции Jenkins создайте Jenkins job с произвольным названием (например, SPO):
1. Нажмите кнопку **New item** ;
2. Выберите тип **Pipeline**.
3. Настройки секции **General**:
   В области **Definition** выберите **Pipeline scripts from SCM** → в **SCM** выберите **Git** и заполните параметры:
   * **Repositories** — созданный ранее репозиторий `monosolution_pipeline` — репозиторий с кодовой базой релизов пайплайна _(см. раздел Подготовка окружения);
   * **Credentials** — созданный ранее *credentials Jenkins SshKeyCreds* _(см. раздел Подготовка окружения);
   * **Script Path** — `deploy-fpi-spo.groovy`.

    ![](./resources/image2021-6-8_14-32-0.png)

4. Настройки секции **Property Content**:
   Необходимо выбрать: `General` –> `Prepare an environment for the run` –> `Property Content`

   **`Параметры:`**
   * **NODE**=Linux_Default \|\| Kubernetes \|\| OpenShift (Jenkins slave, на которых будет выполняться операция развертывания)
   * **ENVIR**=mmv — наименование стенда (условное название стенда, например mmv или ift — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **CONFIG_DIR_LIST**=main:main - блок стенда (наименование папки с конфигурациями, которая будет создана в репозитории common), main — директория конфигурации стенда, директория конфигурации в общем случае может быть только одна
   * **CHANNEL**=monosolution (сегмент) — приведен пример значения (значение должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **SCRIPTS_GIT_SSH_URL**=<SSH путь до репозитория Ansible-скриптов DeployTools.scripts (см. раздел [Подготовка окружения](../../documents/installation-guide/preparing.md) -> Подготовка элементов развертывания)>.

   ![](./resources/image2021-6-8_14-32-44.png)

5. Сохраните настройки.
6. Добавьте файл subsystems_spo.json в репозиторий common. Пример заполнения subsystems_spo.json:

<!-- start-subsystems-spo-json -->

   ```json
   {
      "__default": {},
      "EXAMPLE_FP": {
         "fpi_name": "<Символьный код используемой подсистемы>",
         "groupId": "<Group ID дистрибутива устанавливаемой подсистемы>",
         "artifactId": "<Artifact ID дистрибутива устанавливаемой подсистемы>",
         "version": "<Version Mask для дистрибутива устанавливаемой подсистемы>"
      }
   }
   ```

<!-- end-subsystems-spo-json -->

7. Выполните реконфигурацию Jenkins job — запуск Service job без параметров.

:::{tip}
Настройка закончена. Можно выполнять установку SPO.
:::

## Создание Security job

**Security job** предназначен для администраторов для настройки новых КТС и перенастройки уже имеющихся.

В инсталляции Jenkins создайте Jenkins job с произвольным названием (например, Security):
1. Нажмите кнопку **New item** ;
2. Выберите тип **Pipeline**.
3. Настройки секции **General**:
   В области **Definition** выберите **Pipeline scripts from SCM** → в **SCM** выберите **Git** и заполните параметры:
   * **Repositories** — созданный ранее репозиторий `monosolution_pipeline` — репозиторий с кодовой базой релизов пайплайна _(см. раздел Подготовка окружения)_;
   * **Credentials** — созданный ранее *credentials jenkins SshKeyCreds* _(см. раздел Подготовка окружения)_;
   * **Script Path** — `deploy-fpi-security.groovy`.

   ![](./resources/image2021-6-8_14-32-0.png)

4. Настройки секции **Property Content**:
   Необходимо выбрать: `General` –> `Prepare an environment for the run` –> `Property Content`

   **`Параметры:`**
   * **NODE**=Linux_Default \|\| Kubernetes \|\| OpenShift (Jenkins slave, на которых будет выполняться операция развертывания)
   * **ENVIR**=mmv — наименование стенда (условное название стенда, например mmv или ift — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **CONFIG_DIR_LIST**=main:main - блок стенда (наименование папки с конфигурациями, которая будет создана в репозитории common), main — директория конфигурации стенда, директория конфигурации в общем случае может быть только одна
   * **CHANNEL**=monosolution (сегмент) — приведен пример значения (значение должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **SCRIPTS_GIT_SSH_URL**=<SSH путь до репозитория Ansible-скриптов DeployTools.scripts (см. раздел [Подготовка окружения](../../documents/installation-guide/preparing.md) -> Подготовка элементов развертывания)>.

    ![](./resources/image2021-6-8_14-32-44.png)

5. Сохраните настройки и выполните реконфигурацию Jenkins job — запуск Service job без параметров.

> Настройка закончена. Можно выполнять установку SPO.

## Создание Integration Job

Integration Job предназначен для настройки интеграционных компонентов на полигоне: в частности MQ и Kafka, и представляет собой Security job с отдельными сценариями запуска (playbooks).

Этапы создания будут аналогичны описанным в разделе выше (см. **Создание Security job**).

Сценарий развертывания **KAFKA_UPDATE_FP**, позволяющий создавать топики в кластере Kafka требует предварительно настройки параметров, указанных в файле конфигурации **_kafka_fp.<fp_name>.json_**, который необходимо разместить в директории `/conf/config/definitions`:
   ```json
   {
       "create_point_to_point_objects": "${create_point_to_point_objects}",
       "point_to_point": {
             "fp_ID": "${fp_ID}",
             "partitions": "${point_to_point.partitions}",
             "replication_factor": "${point_to_point.replication_factor}",
              "retention_ms": "${point_to_point.retention_ms}",

              "retention_bytes": "${point_to_point.retention_bytes}",
              "max_message_bytes": "${point_to_point.max_message_bytes}"
       },
       "create_pubsub_objects": "${create_pubsub_objects}",
       "pubsub": {
             "partitions": "${pubsub.partitions}",
             "replication_factor": "${pubsub.replication_factor}",
             "retention_ms": "${pubsub.retention_ms}",

             "retention_bytes": "${pubsub.retention_bytes}",
             "max_message_bytes": "${pubsub.max_message_bytes}",
             "topics_list": [
                  "${pubsub_1_name}",
                  "${pubsub_2_name}"
             ]
        }

   }
   ```

Параметрами для заполнения данного файла являются:

| Название параметра                              | Описание                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------------------------------- |------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `create_point_to_point_objects`	              | Флаг управления создания топиков `point to point`. Значения: `"on"`, `"off"`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `fp_ID`	                                      | Имя приложения, используемое в маске имени топиков `point to point`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `point_to_point.partitions`                     | Число разделений для топиков `point to point`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `point_to_point.replication_factor`             | Фактор репликации для топиков `point to point`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `point_to_point.retention_ms`                   | Время хранения сообщения в топиках в миллисекундах для топиков `point to point`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `point_to_point.retention_bytes`                | Максимальный размер разделений, рост до которого возможен до того момента, как будут отброшены старые сегменты журнала для топиков `point to point`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `point_to_point.max_message_bytes`              | Максимальный размер сообщения в байтах для топиков `point to point`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `create_pubsub_objects`                         | Флаг управления создания топиков **pubsub**. Значения: `"on"`, `"off"`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `pubsub.partitions`	                          | Число разделений для топиков **pubsub**.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `pubsub.replication_factor`	                    | Фактор репликации для топиков **pubsub**.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `pubsub.retention_ms`                           | Время хранения сообщения в топиках в миллисекундах для топиков **pubsub**.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `pubsub.retention_bytes`                        | Максимальный размер разделений, рост до которого возможен до того момента, как будут отброшены старые сегменты журнала для топиков **pubsub**.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `pubsub.max_message_bytes`                      | Максимальный размер сообщения в байтах для топиков **pubsub**.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `pubsub_1_name`, <br> `pubsub_2_name`, <br> ... | Имена топиков **pubsub**. Количество и имена должны совпадать с содержимым `pubsub.topics_list` из файла **_kafka_fp.<fp_name>.json_**, размещенного в дистрибутиве. <br> Для типа взаимодействия "_Публикация-подписка_" название топиков можно построить по формату ниже (что обеспечит его уникальность) или определить самостоятельно, убедившись заранее, что данное имя уникально в рамках кластера `<INNER_ZONE>.<SERVICE_NAME>.<SERVICE_VERSION>`, где <br> &nbsp;&nbsp; ◦ **<INNER_ZONE>** — идентификатор локации, внутри которой осуществляется рассылка (блок, сегмент и т.п.). В имени топиков необходимо прописать `{{ INNER_ZONE }}`, для того чтобы значение подтягивалось из среды **common**; <br> &nbsp;&nbsp; ◦ **<SERVICE_NAME>** — наименование сервиса; <br> &nbsp;&nbsp; ◦ **<SERVICE_VERSION>** - версия сервиса.     |

В результате для создания топиков Kafka необходимо:

1. Добавить в дистрибутив конфигурационные файлы _kafka_fp.<fp_name>.conf_, заполненные по инструкции выше.
2. Использовать версию пайплайна не ниже `release/D-01.038.500-21695`.
3. Выполнить миграцию дистрибутива **common** на версию не ниже `CI01027901_AS_EFS_Installer_Common_UKOFL-D-01.001.00-132` (для сегмента Platform V Frontend High Load).
4. Использовать версию скриптов Ansible не ниже `release/D-01.001.0-450`.
5. Написать ЗНО, в котором будут заданы создать следующие правила ACL на кластере Kafka:

   | Resource type | Resource name | Principal                             | Host | Operation | Permission type |
   |---------------|---------------|---------------------------------------|------|-----------|-----------------|
   | TOPIC         | *             | DN сертификата gatewayClientCer       | *    | READ      | ALLOW           |
   | CLUSTER       | kafka-cluster | DN сертификата gatewayClientCer       | *    | ALTER     | ALLOW           |
   | CLUSTER       | kafka-cluster | DN сертификата gatewayClientCer       | *    | CREATE    | ALLOW           |
   | GROUP         | *             | DN сертификата приложения-потребителя | *    | READ      | ALLOW           |
   | GROUP         | *             | DN сертификата приложения-потребителя | *    | DESCRIBE  | ALLOW           |

> Сертификат `gatewayClientCer` должен быть включен в Jenkins credentials, именно из-под этого сертификата будет работать Jenkins job в режиме mTLS.

Следующим шагом, на стенде необходимо сослаться в inventory приложения группы Kafka на группу брокеров из **_globalInventory_** :

```yaml
[local]
localhost ansible_connection=local

[kafka:children]
unified_cluster # Группа с брокерами KAFKA из globalInventory

.....................

[hosts:children]
local
kafka
.....................
```

В свою очередь в группе брокеров Kafka в **_globalInventory_** необходимо обязательно указать параметр `listener_port` (должен быть равен порту listeners Kafka: обычно 9092 или 9093).

Опционально, можно задать режим работы Jenkins job (с поддержкой **mTLS** или без нее), через параметр `mtls_mode`. Если не указать параметр в **_globalInventory_**, то будет взят одноименный параметр из среды **common** (файл **_kafka_common.conf.yml_**).

Пример заполнения **_globalInventory_** :

```yaml
[unified_cluster:vars]

listener_port=9092

mtls_mode=true

ansible_user="{{ kafka_user }}"

ansible_ssh_pass="{{ kafka_ssh_pass }}"

# Или ключ ansible_ssh_private_key_file="{{ xxxx_ssh_cred }}"

[unified_cluster]

xxx.xxx.xxx.xxx

yyy.yyy.yyy.yyy

zzz.zzz.zzz.zzz
```

Для корректной выдачи ACL на топики необходимо заполнить параметр `mtls_dn` из среды **common** (файл `kafka_common.conf.yml`). По умолчанию данный параметр идет пустой строкой, нв которую необходимо вписать DN от клиентских сертификатов приложения.

## Создание AT MVN job

**AT MVN job** предназначен для запуска тестов, разработанных командой устанавливаемого компонента. Jenkins job производит запуск в офлайн режиме, в связи с этим требуется собранный дистрибутив с зависимостями, используемыми командами, при запуске тестов и приложения.

**`Пререквизиты: `**
* Дополнительная проектная область в SCM системе аналогичная по наименованию уже созданной, с добавлением суффикса `_at`. Пример: `exampleProjectName` → `exampleProjectName_at`.
* Репозиторий пайплайна, аналогичный созданному в основной области с добавлением суффикса `_at`. Пример: `monosolution_pipeline` → `monosolution_pipeline_at`.
* Миграция АТ репозитория при помощи Service job.

В инсталляции Jenkins создайте Jenkins job с произвольным названием (например, Security):
1. Нажмите кнопку **New item** ;
2. Выберите тип **Pipeline**.
3. Настройки секции **General**:
   В области **Definition** выберите **Pipeline scripts from SCM** → в **SCM** выберите **Git** и заполните параметры:
   * **Repositories** — созданный ранее репозиторий `monosolution_pipeline_at` — репозиторий с кодовой базой релизов пайплайна _(см. раздел Подготовка окружения)_;
   * **Credentials** — созданный ранее *credentials jenkins SshKeyCreds* _(см. раздел Подготовка окружения)_;
   * **Script Path** — `deploy-fpi-at-mvn.groovy`.

   ![](./resources/at_mvn_job.png)

4. Настройки секции **Property Content**:
   Необходимо выбрать: `General` –> `Prepare an environment for the run` –> `Property Content`

   **`Параметры:`**
   * **NODE**=Linux_Default \|\| Kubernetes \|\| OpenShift (Jenkins slave, на которых будет выполняться операция развертывания)
   * **ENVIR**=mmv — наименование стенда (условное название стенда, например mmv или ift — должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **CONFIG_DIR_LIST**=main:main - блок стенда (наименование папки с конфигурациями, которая будет создана в репозитории common), main — директория конфигурации стенда, директория конфигурации в общем случае может быть только одна
   * **CHANNEL**=monosolution (сегмент) — приведен пример значения (значение должно совпадать с идентификатором репозиториев, созданных в п.3 раздела ["Подготовка окружения компонента Deploy tools (CDJE)"](../../documents/installation-guide/preparing.md) -> "Настройка стенда")
   * **SCRIPTS_GIT_SSH_URL**=<SSH путь до репозитория Ansible-скриптов DeployTools.scripts (см. раздел [Подготовка окружения](../../documents/installation-guide/preparing.md) -> Подготовка элементов развертывания)>.

   ![](./resources/image2021-6-8_14-32-44.png)

5. Сохраните настройки и выполните реконфигурацию Jenkins job — запуск Service job без параметров.

> Настройка закончена. Можно выполнять запуск АТ.
