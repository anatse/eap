# Выборочная установка приложений

:::{important}
Наименования директории с конфигурациями сборки контейнера и развертывания приложения сервиса в OpenShift должно соответствовать имени `application` из используемого **_distrib.yaml_**  
В случае, если часть дистрибутива версионируется, а часть — нет, для неверсионируемых **Deployment Units** (DU) 
необходимо указать `version: 'unver'`.
:::

Выборочная установка может применяться в случае необходимости установки не всех DU используемого приложения, а лишь определенного набора заданных единиц. Для этого следует выполнить следующие шаги:

1. В файле **custom_property.conf.yml** задать имя переменной, на которую будут ссылаться в файле _distrib.yaml_:

    ```yaml
    FTS_REPLICATION_ENABLED: false
    ```

2. В файле **_distrib.yaml_** задать список `applications` следующим образом:

```yaml
# Ожидаемый список приложений для развертывания в OpenShift
applications_:
  "ufs-file-transfer-service":
    config_fp_name: 'ufs-file-transfer-service'
    deploymentUnit: 'ufs-file-transfer'
    sup2configFile: 'ufs-file-transfer-service_config.json'
 
  "ufs-file-transfer-listener":
    config_fp_name: 'ufs-file-transfer-listener'
    deploymentUnit: 'ufs-file-transfer-listener'
    sup2configFile: 'ufs-file-transfer-listener_config.json'
 
  "ufs-file-transfer-scheduler":
    config_fp_name: 'ufs-file-transfer-scheduler'
    deploymentUnit: 'ufs-file-transfer-scheduler'
    sup2configFile: 'ufs-file-transfer-scheduler_config.json'
    
# Пример (НЕОБЯЗАТЕЛЬНО везде писать version)
    version: 'unver'
 
# Список всех приложений
applications_rep:
  "ufs-file-transfer-service":
    config_fp_name: 'ufs-file-transfer-service'
    deploymentUnit: 'ufs-file-transfer'
    sup2configFile: 'ufs-file-transfer-service_config.json'
 
  "ufs-file-transfer-listener":
    config_fp_name: 'ufs-file-transfer-listener'
    deploymentUnit: 'ufs-file-transfer-listener'
    sup2configFile: 'ufs-file-transfer-listener_config.json'
 
  "ufs-file-transfer-scheduler":
    config_fp_name: 'ufs-file-transfer-scheduler'
    deploymentUnit: 'ufs-file-transfer-scheduler'
    sup2configFile: 'ufs-file-transfer-scheduler_config.json'
 
  "ufs-file-transfer-replicator":
    config_fp_name: 'ufs-file-transfer-replicator'
    deploymentUnit: 'ufs-file-transfer-replicator'
    sup2configFile: 'ufs-file-transfer-replicator_config.json'

# Результирующий список приложений для развертывания в OpenShift зависит от значения переменной FTS_REPLICATION_ENABLED
# Переменная может иметь другое название, важно лишь ее наличие в файле custom_property.conf.yml
applications: "{{ applications_rep if FTS_REPLICATION_ENABLED|default(false) else applications_ }}"
```

Можно указывать общие для всех **ear** конфигурационные файлы формата: **`*<fpi_name>*.all.conf`**.

Структура дистрибутива для развертывания на OpenShift должна выглядеть следующим образом:

```yaml
package
├── conf
│   └── openshift
│       ├── configmaps                   # Директория, предназначенная для хранения configmaps.
│       │   │                            # Configmaps генерируются автоматически из существующих 
│       │   │                            # конфигурационных файлов `/conf/config/parameters`,
│       │   │                            # имена которых начинаются с `config_fp_name`, указанных
│       │   │                            # в файле distrib.yaml.
│       │   │                            # Если этого недостаточно, можно вручную описать требуемые
│       │   │                            # configmap и разместить их в данной папке.
│       │   │                            # Для разработки configmap разрешено ссылаться на параметры
│       │   │                            # из уже используемых конфигураций `/conf/config/parameters` 
│       │   │                            # с использованием конструкции `{{lookup('custom_vars','имя_параметра')}}`
│       │   ├── custom1.yaml             
│       │   └── <config_map>.yaml        
│       ├── security-bh                  # Директория с конфигурациями сборки контейнера и развертывания
│       │   │                            # приложения сервиса в OpenShift, в данном примере — БТС СА.
│       │   │                            # Имя директории должно соответствовать имени application 
│       │   │                            # из используемого distrib.yaml
│       │   ├── istio                    # Содержит EAR-специфичные конфигурационные файлы.
│       │   │   │                        # Общие конфигурации для всех units размещаются в центральной папке istio.
│       │   │   │                        # По желанию в каждой папке DU можно сделать полный набор конфигураций,
│       │   │   │                        # например, если каждый модуль будет развернут в отдельном проекте или кластере OpenShift
│       │   │   ├── config
│       │   │   └── deployments
│       │   ├── configmaps               # Аналогична ранее описанной папке configmaps, но применяется
│       │   │   │                        # только при per-ear развертывании. В остальных случаях
│       │   │   │                        # данную папку создавать не требуется
│       │   │   └── <config_map>.yaml    
│       │   ├── Dockerfile                      
│       │   ├── configCheck.sh          
│       │   ├── entry_point.sh          
│       │   ├── dc.yaml                 
│       │   ├── svc.yaml                          
│       │   └── route.yaml               
...
```
