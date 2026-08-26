# Установка агентов в пространство имен потребителей

Данная инструкция описывает сценарии настройки и использования функциональности "агентов". Агенты должны устанавливаться совместно с потребителями, которые в свою очередь используют их для своих нужд, например — сбора статистики через приложение-клиента мониторинга.

## Краткое описание способов установки агентов к потребителям

Установка агентов может быть выполнена следующими способами:

1. Установка агентов в произвольное пространство имен силами потребителя.  
   Данный способ установки агента заключается в использовании Agent job, это позволяет потребителю самостоятельно установить набор агентов в необходимые пространства имен через [ряд настроек](#настройка-конфигурационных-файлов-для-установки-в-произвольное-пространство-имен-силами-потребителя) в UI Jenkins.
2. Установка агента через функциональность компонентов:
  - Установка агента с помощью поля `agents` в subsystems.json.  
    Данный способ установки агента заключается в описание необходимых компонентов (агентов) через конфигурационный файл среды subsystems.json, что позволяет потребителю выбирать дополнительные компоненты (агенты) для установки в UI Jenkins -> Deploy job.
  - Установка с помощью зависимостей в дистрибутиве потребителя (поле `profiles`).  
    Данный способ установки агента заключается в описание необходимых компонентов (агентов) через конфигурационный файл среды environment.json и конфигурационный файл дистрибутива pipeline.yml, что позволяет потребителю выбирать дополнительные компоненты (агенты) для установки в UI Jenkins -> Deploy job.
  
## Подготовка конфигураций в дистрибутиве для установки агентов в произвольное пространство имен силами потребителя

### Доработка потребителей агентов

Каждый продукт, использующий агенты, должен параметризовать метки своих Deployment `egress` и `ingress`. Пример package/conf/config/<fp_name>.conf:

```properties
# ...
agent.ose.istio.all.common.ingressAppSelector=<application_ingress_deployment_name>
agent.ose.istio.all.common.egressAppSelector=<application_egress_deployment_name>
agent.ose.istio.all.common.ingressIstioSelector=<application_ingress_deployment_name>
agent.ose.istio.all.common.egressIstioSelector=<application_egress_deployment_name>
# ...
```

В Deployment `egress` и `ingress` должна быть ссылка на параметр. Пример package/conf/openshift/istio/deployments/egress/egress-dc.yaml:

```yaml
kind: Deployment
apiVersion: apps/v1
metadata:
  # ...
  labels:
    app: {{ lookup('vars', 'agent.ose.istio.all.common.egressAppSelector', default='<application_egress_deployment_name>') }}
    istio: {{ lookup('vars', 'agent.ose.istio.all.common.egressIstioSelector', default='<application_egress_deployment_name>') }}
    # ...
spec:
  selector:
    matchLabels:
      app: {{ lookup('vars', 'agent.ose.istio.all.common.egressAppSelector', default='<application_egress_deployment_name>') }}
      istio: {{ lookup('vars', 'agent.ose.istio.all.common.egressIstioSelector', default='<application_egress_deployment_name>') }}
# ...
```

### В агентских конфигурациях Service и Gateway в селекторе сослаться на указанные параметры

Агент должен в своих конфигурациях Service и Gateway в селекторе сослаться на параметр `agent.ose.istio.all.common.egressSelector` или `agent.ose.istio.all.common.ingressSelector`.
Пример package/conf/openshift/istio/deployments/egress/egress-dc.yaml:

```yaml
#  Egress
# ...
spec:
  selector:
    app: {{ lookup('vars', 'agent.ose.istio.all.common.egressAppSelector', default='<префикс, например egressgateway-umon->'+projectName) }}
    istio: {{ lookup('vars', 'agent.ose.istio.all.common.egressIstioSelector', default='<префикс, например egressgateway-umon->'+projectName) }} 
# ...
# Ingress
# ...
spec:
  selector:
    app: {{ lookup('vars', 'agent.ose.istio.all.common.ingressAppSelector', default='<префикс, например egressgateway-umon->'+projectName) }}
    istio: {{ lookup('vars', 'agent.ose.istio.all.common.ingressIstioSelector', default='<префикс, например egressgateway-umon->'+projectName) }} 
# ...
```

:::{warning}
Имена K8S/OpenShift ресурсов агента не должны изменяться, чтобы при обновлении версии агента не возникало конфликтов с существующими ресурсами.
:::

:::{warning}
Имена стендозависимых параметров агент должны начинаться с префикса: `agent_<agentName>`, чтобы избежать коллизий со стендозависимыми параметрами компонента в пространство которого разворачивается агент.
:::

:::{warning}
Имена файлов стендозависимых параметров также должны содержать суффикс `<agentName>` и выглядеть как: `<config_fp_name>_<agentName>.conf`.
:::

## Подготовка конфигураций для установки с помощью зависимостей в дистрибутиве потребителя (поле profiles)

Раздел описывает сценарий установки агента как зависимость в POM-файле потребителя.

Согласно инструкциям из CI Jenkins job необходимо указать агента как зависимость в поле `profiles` внутри конфигурационного файла pipeline.yml:

```yaml
profiles:
  unimon_agent:
    - groupId: "<groupId>"
      artifactId: "<artifactId>" 
      version: "<Версия Дистрибутива>" 
      type: "<Тип архива>" # Пример zip
      classifier: "<classifier>" # Пример distrib
```

Следующим шагом необходимо выполнить [настройки конфигурационных файлов на среде для установки с помощью зависимостей в дистрибутиве потребителя (поле profiles)](#установка-агентов-заданных-явной-связью-с-дистрибутивом-приложения-на-этапе-сборки).

## Настройка конфигурационных файлов для установки в произвольное пространство имен силами потребителя

Инструкция описывает подготовку и использование специальной настройки Deploy job, позволяющую устанавливать агента к потребителю.
Целевое использование предполагает установку агента силами потребителя, через определенные настройки, которые появляются в Deploy job. В дальнейшем Deploy job с этой настройкой будем называть Agent job.

Для настройки конфигурационных файлов на среде для установки в произвольное пространство имен силами потребителя необходимо:
1. В настройках Deploy job в Properties Content необходимо добавить параметр `DEPLOY_TO_OSE_NAMESPACE` со значением `true` для того, чтобы после реконфигурации Deploy Job появились необходимые для развертывания агента поля в UI Jenkins job:  
   ![](./resources/img-1.png)  
2. Выполнить реконфигурацию Deploy job, запустив ее сборку без параметров. 
3. Заполнить по необходимости появившееся в UI Agent job дополнительные поля:
   ![](./resources/img-2.png)
4. Выбрать необходимые пункты для установки в пространство имен: `OPENSHIFT_DEPLOY`, `INGRESS_EGRESS_DEPLOY`, `MIGRATION_FP_CONF`, выбрать версию агента, заполнить дополнительные поля, указанные выше.

### Дополнительные поля для развертывания агента

#### DEPLOY_TO_OSE_NAMESPACE_MULTICLUSTER 

Поле `DEPLOY_TO_OSE_NAMESPACE_MULTICLUSTER` предназначено для переопределения стандартных полей файла multiClusters.json, расположенных на среде.
Так как агент ставится в произвольное пространство имен, значит необходимо полностью контролировать параметры проекта OSE, токена и прочие, необходимые для установки.

```json
{
  "openshiftCluster": "https://api.<host-name>:<port>",
  "openshiftSATokenCred": "test_secret_token",
  "openshiftProjectName": "<project-name>",
  "openshiftControlPlane": "<project-control-panel>",
  "openshiftRoutersFQDN": [
    "< IP_ADDRESS >"
  ],
  "openshiftNewRoute": "test.apps.<host-name>",
  "openshiftAppsDomain": "apps.<host-name>",
  "openshiftWebConsole": "https://console-openshift-console.apps.<host-name>/k8s/cluster/projects",
  "openshiftEnvoyImage": "registry.redhat.io/openshift-service-mesh/<...>"
}
```

#### DEPLOY_TO_OSE_NAMESPACE_FIELD 

Форма `DEPLOY_TO_OSE_NAMESPACE_FIELD` предназначена для переопределения параметров, расположенных в дистрибутиве агента.
Если параметров нет в исходном файле, то они будут добавлены, а если есть, то перезаписаны.
Важно помнить, что переопределение и добавление новых параметров происходит после миграции в репозиторий приложения.  

**fp_repo** — корень репозитория приложения после миграции. В нем можно переопределить все то, что было смигрировано в репозиторий, зачастую это следующие файлы:
- conf/config/parameters/*.conf;
- conf/custom_property.conf.yml.

Например, если необходимо переопределить параметры для файла opm_unimon.all.conf, изменения в конфигурации параметров будут выглядеть следующим образом:

```json
{
  "fp_repo/conf/config/parameters/opm_unimon.all.conf": {
    "agent.ose.istio.all.common.egressAppSelector": "istio-egressgateway-pacman-unver",
    "agent.ose.istio.all.common.egressIstioSelector": "egressgateway-pacman-unver",
    "agent.ose.istio.all.common.ingressAppSelector": "istio-ingressgateway-pacman-unver",
    "agent.ose.istio.all.common.ingressIstioSelector": "ingressgateway-pacman-unver"
  }
}
```

Аналогично для файлов в дистрибутиве приложении до миграции:  
**distrib_repo** — это корень дистрибутива агента, то есть через его настройку можно переопределить параметры в дистрибутиве.

Пример с добавлением секретов, которые необходимо установить через манифест Secrets:

```
  "distrib_repo/conf/distrib.yml": {
    "secrets": ["test"]
  }
```

Таким образом можно обозначить, в каком файле (или файлах) и какие параметры необходимо переопределить, внутри агента.
Агент должен подготовить cookbook, предоставляющий описание параметров и их имен, чтобы потребитель мог понимать, что конкретно ему необходимо под себя настроить.

#### DEPLOY_TO_OSE_NAMESPACE_INCLUDE_OR_EXCLUDE_FILES 

Форма `DEPLOY_TO_OSE_NAMESPACE_INCLUDE_OR_EXCLUDE_FILES` позволяет удалить файлы агента, обеспечивая большую гибкость установки.

Используются два типа списков:
- `exclude` — список файлов на удаление;
- `include` — список файлов, которые нужно сохранить, а остальные попадут под удаление.

Пример конфигурации параметров для удаления `deploymentConfig` файлов `ingress` и `egress`:

```
  {
    "exclude": [
      "distrib_repo/conf/openshift/ufs-sm-channel/istio/deployments/ingress/dc-ingress.yaml",
      "distrib_repo/conf/openshift/ufs-sm-channel/istio/deployments/egress/dc-egress.yaml"
    ]
  }
```

, где **distrib_repo** — корень дистрибутива, как и в примерах выше.

#### DEPLOY_TO_OSE_NAMESPACE_TOKEN

В поле `DEPLOY_TO_OSE_NAMESPACE_TOKEN` необходимо прописать токен, который будет использоваться для авторизации в пространстве имен.
Если оставить это поле пустым, тогда будет использоваться параметр `openshiftSATokenCred` из файла multiClusters.json в репозитории common или переопределенный через поле `DEPLOY_TO_OSE_NAMESPACE_MULTICLUSTER`.
Значением этого параметра является ID Jenkins Credentials, в котором хранится токен для доступа в пространство имен.
То есть для каждого потребителя должен быть явно указан токен или Jenkins Credentials, который позволит авторизоваться в пространстве имен.

#### DEPLOY_TO_OSE_NAMESPACE_SECRET_RESOURCES

Поле `DEPLOY_TO_OSE_NAMESPACE_SECRET_RESOURCES` необходимо для развертывания дополнительных секретов, которые будут взяты из Jenkins User Credential.
Необходимо завести YAML с необходимым количеством манифестов `kind: Secrets`, разделенных между собой строкой с тремя тире.

![](./resources/img-3.png)

Чтобы User Credential появился внутри списка, необходимо завести его в своем профиле Jenkins (тип должен быть `= secret file`) и поставить галочку в поле **List user credentials**.
После выбора Credentials, он будет загружен в OpenShift вместе с другими.

## Сценарий использования агентской Jenkins job в связке с компонентом AutoInstaller (AENG)

Агентскую Jenkins job можно также использовать совместно с AutoInstaller job, которая предназначена для выполнения нескольких сценариев Deploy job (развертывание нескольких приложений по кнопке).
В данном случае используются возможности компонента AENG для запуска нескольких агентских Jenkins job в параллель, чтобы автоматизировать и облегчить использование агентской Jenkins job.

Компонент AENG использует файлы: [installer.yaml](./resources/installer.yaml), сценарий [scenario.json](./resources/scenario.json) и реестр [reester.json](./resources/reester.json).

После реконфигурации Jenkins job, при правильной настройке файлов AENG, UI Jenkins будет выглядеть следующим образом:

![](./resources/img-4.png)

Заполняя эти параметры при корректно настроенном installer.yaml (в нем для каждого запуска указаны тип стенда, потребитель и агент) можно запускать в удобном режиме несколько агентских Jenkins job.
Агенты, как и потребители, могут быть описаны через запятую.

**На что необходимо обращать внимание при использовании:**

1) В случае использования `DEPLOY_TO_OSE_NAMESPACE_SECRET_RESOURCES` при полной изоляции от переменных среды, необходимо исключить все шаблонные secrets через поле `DEPLOY_TO_OSE_NAMESPACE_INCLUDE_OR_EXCLUDE_FILES`.
2) Для корректного разрешения параметров селекторов в агенте (так как ставится только агент без потребителя) потребителю необходимо добавить дополнительные параметры к агенту, учитывающие имена его селекторов.
3) Важно помнить о том, что наименование селекторов из потребителя необходимо занести в поле `DEPLOY_TO_OSE_NAMESPACE_FIELD`, так как в случае со standalone установкой агента в пространстве имен их не будет.

## Настройка конфигурационных файлов на среде для установки агента через функциональность компонентов

### Установка агентов, заданных администратором на уровне среды в разрезе приложения

Данная инструкция описывает процесс установки агента к потребителю через дополнительную настройку в конфигурационном файле subsystems.json.  

Для установки агентов заданных администратором на уровень среды в разрезе функциональной подсистемы необходимо:
1. Установить параметры `useMavenForDownload` и `enableComponentsUI` в значение `true` в файле environment.json.
2. Для приложения, которому собираемся установить агента, заполнить секцию `agents`, c перечислением параметров агента в конфигурационном файле subsystems.json.  
   Пример заполнения subsystems.json:

   ```json
   "DOCGEN": {
    "artifactId": "<artifactId>", 
    "fpType": "<fpType>", 
    "fpi_name": "<fpi_name>", 
    "openshiftProjectName": "<Наименование namespace>", 
    "strict": "true",
    "versionFilter": "<Фильтр версий>", 
    "repoFullName": "<Полный путь>", 
    "agents": { // <- эта часть JSON-файла определяет агента для приложения (можно указать несколько агентов через запятую)
      "UFS_MONITORING_CLIENT": {
        "groupId": "Nexus_PROD",
        "artifactId": "CI02702773_MON",
        "version": "D-03.000.00-1187_client", // <- GAV агента
        "fpi_name": "ufs-monitoring", // <- обязательный параметр fpi_name, такой же как и если бы агент устанавливался в режиме standalone (узнавать у разработчиков агента)
        "exclude": [ // <- параметры exclude/include, которые позволяют удалять из агента его конфигурационные файлы
          "package/conf/openshift/istio/deployments/ingress/ingress-dc.yaml",
          "package/conf/openshift/istio/deployments/egress/egress-dc.yaml"
        ]
      }
    }
   }
   ```

   Таким образом можно задать агентов для определенного приложения, с описанием их расположения в Nexus.
   Помимо указания, где лежит дистрибутив агента в Nexus, необходимо задать для него `fpi_name`, а также через секции `include/exclude` описать те файлы, которые необходимо исключить из дистрибутива агента:
   - `exclude` — определяет удаление конкретных файлов;
   - `include` — определяет включение конкретных файлов.
3. Реконфигурировать Jenkins job.  
   После реконфигурации (запуска без параметров) появится секция **COMPONENTS**, в которой будут отображены агенты помимо основного приложения:  
   ![](./resources/img-5.png)
4. Произвести миграцию конфигурационных файлов агента и основного приложения.  
   Для того чтобы настроить параметры агента под потребителя, необходимо выбрать несколько профилей агентов, а затем произвести миграцию конфигурационных файлов в репозиторий приложения (сценарий MIGRATION_FP_CONF):
   ![](./resources/img-6.png)
   После миграции помимо конфигурационных файлов основного приложения, в репозитории приложения появятся конфигурации агента. На этом этапе необходимо их заполнить/сконфигурировать под потребителя.
   ![](./resources/img-7.png)
5. Выбрать несколько профилей и необходимые параметры установки в пространство имен.  
   Агент будет установлен вместе с основным приложением.

### Установка агентов, заданных явной связью с дистрибутивом приложения на этапе сборки

Для установки агентов, заданных явной связью с дистрибутивом приложения на этапе сборки, необходимо:  
1. Добавить конфигурацию агента в секцию `downloadProfiles` в environment.json:  

   ```json
   "downloadProfiles": {
    "unimon_agent": { // <- администратор называет агента, который должен принести потребитель как зависимость
        "childUnpackDir": "agents/${artifactId}", // <- должно быть неизменным всегда
        "dependenciesUnpackIncludes": "package/conf/**/*", // <- должно быть неизменным всегда
        "dependenciesUnpackExcludes": "", // <- должно быть неизменным всегда
        "fpi_name": "<заполняется fpi_name агента>", // <- Пример: opm_unimon
        "app_name": ["<заполняется под агента аналогично app_name потребителей>", "<заполняется под агента аналогично app_name потребителей>"], // <- ОПЦИОНАЛЬНО // Пример: ["unimon-agent", "unimon-sender"]
        "disabled": "false", // <- если в "true", то агент будет исключен из списка доступных
        "exclude": [ // <- через директиву include/exclude можно оставлять только описанные в include файлы или удалять конкретные, которые описаны в exclude
          "package/conf/openshift/istio/deployments/ingress/ingress-dc.yaml",
          "package/conf/openshift/istio/deployments/egress/egress-dc.yaml"
        ]
    }
   }
   ```

2. Реконфигурировать Jenkins job, в результате чего появится новое поле **DOWNLOAD_PROFILES** в UI Jenkins job:
   ![](./resources/img-8.png)
3. Произвести миграцию конфигурационных файлов агента и основного приложения.  
   Для того чтобы настроить параметры агента под потребителя, необходимо выбрать нужные агенты через поле `DOWNLOAD_PROFILES`, а затем произвести миграцию конфигурационных файлов в репозиторий приложения (сценарий MIGRATION_FP_CONF).
   После миграции помимо конфигурационных файлов основного приложения, в репозитории приложения появятся конфигурационные файлы агента.
   На этом этапе необходимо обратиться к инструкции агента для того, чтобы настроить его параметры под приложение потребителя.
4. Выбирать нужные агенты в секции `DOWNLOAD_PROFILES` и запустить Jenkins job.  
   Для выбранных агентов будет выполнена установка их дистрибутивов аналогично дистрибутиву выбранного приложения в соответствии с выбранными настройками в Jenkins job развертывания.


### Управление приоритетом при распаковке дистрибутива

Для каждого профиля в environment.json можно определить набор правил распаковки родительского дистрибутива и его зависимостей:

```yaml

    "__defaults": {
        /* ... */
        "downloadProfiles": {
            "develop": {
                parentUnpackIncludes: [],
                parentUnpackExcludes: [],
                childUnpackDir: "",
                parentUnpackDir: "",
                dependenciesUnpackIncludes: [],
                dependenciesUnpackExcludes: [
                    "package/conf"
                ]
            }
        }
        /* ... */
    }
```

При этом с версии Platform V DevOps Tools (DOT) 1.7 появились новые параметры фильтрации профилей для фильтрации зависимых cfg-дистрибутивов, а именно:
- `dependenciesCfgUnpackIncludes`;
- `dependenciesCfgUnpackExcludes`.
