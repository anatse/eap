# Использование точек расширения

## Точка расширения `replace_file.sh`

`replace_file.sh` — точка расширения для замены/добавления файлов.

Текст точки расширения:

```sh
#!/bin/bash

repository_dir=$(basename $distrib_repo .git) # определение названия папки, куда клонируются компоненты с репозитория

git clone https://$repo_cred_LOGIN:$repo_cred_PASSWORD@$distrib_repo

cd $repository_dir

if [ $? -eq 1 ]; then
echo "Не удалось клонировать указанный в конфигурационном файле репозиторий. Проверьте корректность URL репозитория и creds для доступа к нему"
exit 1
fi

component_dirs=$(find $(pwd) -maxdepth 1 -mindepth 1 -type d ! -path *git*) # Определение абсолютного пути компонентов из директории test_repository, с глубиной поиска 1. То есть, находим
# только поддиректории test_repository, а именно:
# /jenkins_slave/workspace/dtds/<USER>/solution_merger/solution/tmp/test_repository/test_mapping-0.9-distrib
# /jenkins_slave/workspace/dtds/<USER>/solution_merger/solution/tmp/test_repository/test_jar-0.13-distrib
component_list=($component_dirs) # Конвертация в list

for component in ${component_list[@]}; do
component_name=$(basename $component)
pattern="${component_name%-distrib*}"
component_to_replace=$(find $WORKSPACE -maxdepth 4 -type d -name "*$pattern*" ! \( -path *git* -o -path "*$repository_dir*" \))
# Определение абсолютного пути компонентов из корневой директории Jenkins job (workspace) с глубиной поиска 4. То есть, находим все компоненты для замены в папке solution:
# /jenkins_slave/workspace/dtds/<USER>/solution_merger/solution/test_mapping-0.9-repacked-1708-distrib.zip-unpacked
# /jenkins_slave/workspace/dtds/<USER>/solution_merger/solution/test_jar-0.13-repacked-1708-distrib.zip-unpacked

    if [ ! -z $component_to_replace ]; then
        cp -a "$component/." "$component_to_replace"
    fi
done
```

Для корректной работы точки расширения необходимо в GitLab CE/Bitbucket создать репозиторий, который будет содержать в себе распакованные архивы с файлами для замены/добавления.

:::{admonition} Важно!
:class: error

1. Названия архивов должны иметь строго определенный формат: `artifactId-version-distrib`.
2. Необходимо соблюдать файловую структуру архивов, так как замена/добавление файлов происходит по сформированному пути в репозитории.
:::

Пример репозитория с архивами:
1. Архив `binaries-D-01.000.02.13501-distrib`, где

    ```yaml
    artifactId: binaries
    version:    D-01.000.02.13501
    ```

2. Архив `test_mapping-0.9-distrib`, где

    ```yaml
    artifactId: test_mapping
    version:    0.9
    ```

Необходимо в архив `binaries-D-01.000.02.13501-distrib` добавить новый файл `package/`**`test.yml`**, а в архиве `test_mapping-0.9-distrib` заменить файл `documentation/documents/administration-guide/`**`info.json`** на файл с таким же именем и создать новую директорию `documentation/`**`instructions`** с набором .txt файлов. Тогда структура репозитория будет выглядеть следующим образом:

```yaml
├── binaries-D-01.000.02.13501-distrib
│   └── package
│       └── test.yml
│
│
│
└── test_mapping-0.9-distrib
    ├── documentation
    │   └── documents
    │        └── administration-guide
    │            └── info.json
    │
    │
    └── instructions
        └── instruction1.txt
        └── instruction2.txt
        └── instruction1.txt
```

Как подключать точку расширения `replace_file.sh`:

```yaml
- name: script
  repo: ssh://git@<host>:<port>/dtds/extension_points.git        # URL репозитория, в котором находится файл с точкой расширения
  branch: master                                                 # ветка в репозитории, где находится файл с точкой расширения
  script_name: replace_file.sh                                   # имя файла с точкой расширения
  stage: 'Unpack_solution'                                       # наименование этапа (stage), для которого включается точка расширения
  phase: 'after'                                                 # этап (stage), на котором включается точка расширения
  distrib_repo: <host>/bitbucket-ci/scm/dtds/test_repository.git # URL репозитория с архивами
  extension_creds:
    repo_cred: tuz_cd_deploytools                                # credentials для доступа к репозиторию с архивами
```

Подключается и запускается на Jenkins job solution-merger. Доступные этапы (stages) для подключения:
1. Unpack_solution с фазой этапа `'after'`.
2. Rebuild_docker с фазой этапа `'before'`, `'after'`.

## Точка расширения `replace_parameters.sh`

`replace_parameters.sh` — точка расширения для добавления параметров-констант.

Текст точки расширения:

```sh
#!/bin/bash

cd ..

yq=${yq}"/yq_linux_amd64"
export PATH=$jq:$yq:$PATH

restricted_dir="$WORKSPACE/сonstants/config"
helm_dir=$(find $WORKSPACE/сonstants -type d -name "helm")

restricted_conf=$(find $restricted_dir -type f -name "restricted.conf")     # абсолютный путь до restricted.conf
restricted_yaml=$(find $restricted_dir -type f -name "restricted.yaml")     # абсолютный путь до restricted.yaml
cp "$restricted_dir/restricted.conf" "$restricted_dir/parameters.conf"      # создаем копию restricted.conf с названием parameters.conf
parameters_conf=$(find $restricted_dir -type f -name "parameters.conf")     # абсолютный путь до parameters.conf
sed -i 's/=.*//' "$parameters_conf"                                         # parameters.conf с параметрами без значений

components=$(find $(pwd) -type d -path "*package/conf" | sed 's/\/\package.*//') # формирование списка компонентов, в которых есть директория package/conf
components_list=($components)

for component in ${components_list[@]}; do
    component_conf_dir=$(find $component -type d -path "*/conf") # абсолютный путь до папки conf компонента

    if [ -f $restricted_conf ] || [ -f $restricted_yaml ]; then
        mkdir -p "$component_conf_dir/constants/config"
    fi

    if [ -d $helm_dir ]; then
        mkdir -p "$component_conf_dir/constants/helm"
        cp -a "$helm_dir/." "$component_conf_dir/constants/helm"
    fi

    conf_files=$(find $component_conf_dir/config $component_conf_dir/data/*/parameters -type f -name "*.conf" 2>/dev/null)
    conf_files_list=($conf_files)

    yaml_files=$(find $component_conf_dir/config -type f -name "*.yaml")
    custom_property_conf_yml=$(find $component_conf_dir -type f -name "custom_property.conf.yml")
    yamls="$yaml_files $custom_property_conf_yml"
    yaml_files_list=($yamls)

    if [[ ${#yaml_files_list[@]} != 0 ]]; then
        for yaml_file in ${yaml_files_list[@]}; do
            yaml_file_dir="$(dirname $yaml_file)"
            # jq-запрос обрабатывает оригинальный yaml_file и restricted.yaml, найдя совпадение по параметрам записывает их в new.yaml,
            # далее сравнивается оригинальный yaml_file и new.yaml, совпадения по параметрам удаляются из yaml_file, результат записывается в edited_orig.yaml
            # удаляются значения, которые имеют значение null или {}
            # объединение результатов restricted json-файлов, чтобы при взаимодействии с каждым оригинальным YAML компонента restricted файл не перезаписывался
            # перезаписываем содержимое restricted.json содержимым temp_restricted.json
            # изменения для оригинального YAML компонента, которые зафиксированы в edited_orig.yaml, переносятся в yaml_file. Находятся все измененные значения, удаляются, подчищаются пустые значения, чтобы вместо перенесенного параметра не оказалось "{}"
            # удаление временных YAML: new.yaml edited_orig.yaml
            if [[ ! -f restricted.json ]]; then echo '{}' > restricted.json; fi;
            $yq eval -o json $yaml_file $restricted_yaml |
            jq -s '.[0] as $orig_json | .[1] as $pers_json | reduce(.[1] | paths) as $pers_path({}; if (IN(($orig_json |paths);$pers_path) and ($pers_json | getpath($pers_path) | type != "object")) then (setpath($pers_path;($pers_json | getpath($pers_path)))) else . end)' |
            $yq -P > new.yaml; $yq eval -o json $yaml_file new.yaml |
            jq -s '.[0] as $orig_json | .[1] as $pers_json | reduce($pers_json | paths) as $pers_path($orig_json; if ($pers_json | getpath($pers_path) | type != "object") then delpaths([$pers_path]) else . end) | walk(if type == "object" then with_entries(select(.value | (. != {}))) else . end)' |
            $yq -P > edited_orig.yaml; $yq eval -o json new.yaml |
            jq  'del(..|nulls) | walk(if type == "object" then with_entries(select(.value | (. != {}))) else . end)' |
            jq -s '.[0] * .[1]' - restricted.json > temp_restricted.json;
            mv -f temp_restricted.json restricted.json;
            $yq -i ' . as $orig | load("edited_orig.yaml") as $editedOrig | [[$editedOrig | .. |select(. == "*") | path | "." + join(".")]] as $editedOrigPaths | [[.. | select(. == "*") | path | map(select(contains(".")) = ("\"" + .) + "\"") | "." + join(".")]] as $origPaths | [$origPaths[] - $editedOrigPaths[]] as $pathsToDelete | $pathsToDelete[] | length as $ptdLength | keys | [.[] | [$pathsToDelete[][$ptdLength - (1 + .)]]] as $revPTD | $orig | $revPTD[][] as $dpath ireduce($orig; del(eval($dpath))) | del(.. | select(tag == "!!map" and length == 0)) | del(.. | select(tag == "!!seq" and length == 0)) | del(.. | select(tag == "!!map" and length == 0))' $yaml_file;
            rm -f new.yaml edited_orig.yaml

            while [ "$($yq 'map(.. | select(tag == "!!map" and length == 0)) | any' $yaml_file)" = "true" ];
            do
                $yq -i 'del( .. | select(tag == "!!map" and length == 0))' $yaml_file
            done

        done
        $yq eval -o yaml restricted.json > restricted.yaml
        cat restricted.yaml | $yq -P > "$component_conf_dir/constants/config/restricted.yaml"
        rm -f restricted.json restricted.yaml
    fi

    if [[ ${#conf_files_list[@]} != 0 ]]; then
        for conf_file in ${conf_files_list[@]}; do
            while IFS= read -r parameter || [ -n "$parameter" ];
            do
                matched_param=$(grep -e "$parameter" $conf_file | sed 's/=.*//')
                if [[ ! -z $matched_param ]]; then
                    matched_parameter=$(grep -e "$matched_param" $restricted_conf)

                    IFS='=' read -ra matched_parameter_info <<< "$matched_parameter"

                    if [ "${matched_parameter_info[1]}" != NULL ]; then
                        echo "$matched_parameter" >> "$component_conf_dir/constants/config/restricted.conf" # дописываем совпавший параметр с необходимым значением в restricted.conf компонента
                    fi

                    sed -i "/${matched_parameter_info[0]}/d" $conf_file
                fi
            done < $parameters_conf
        done
    fi
done

rm -r "$WORKSPACE/сonstants"
```

Точка расширения формирует в архиве по пути `<название архива>/package/conf/constants/config` файлы **restricted.conf**, **restricted.yaml** с неизменяемыми параметрами.
Директория **constants** и ее содержимое создается точкой расширения. Чтобы параметр с новым значением попал в `<название архива>/package/conf/constants/config/`**`restricted.conf`** или
`<название архива>/package/conf/constants/config/`**`restricted.yaml`**, необходимо чтобы его название совпало с названием параметра из оригинального файла архива и `/restricted.conf`
в репозитории с конфигурацией Solution Merger (рядом с **merger.yaml**). Совпавший параметр удаляется из оригинальных файлов архива.

Если указанный в **restricted.yaml**/**restricted.conf** репозитория параметр не совпадает ни с одним из параметров оригинальных файлов архива, то этот параметр не появится в
**restricted.yaml**/**restricted.conf** архива и оригинальные файлы не будут видоизменены.

Если в репозитории присутствует `constants/helm/`**`values.yaml`**, то директория **helm** копируется в созданную точкой расширения директорию `<название архива>/package/conf/constants/`**`helm`**.

Комментарии в оригинальных файлах архива сохраняются, если они не находятся на одной строке вместе с параметром, который попадает под замену.

Как должен выглядеть репозиторий с конфигурацией Solution Merger:

```yaml
├── constants
│   ├── config
│   │    ├── restricted.yaml
│   │    └── restricted.conf
│   │
│   │
│   └── helm
│        └── values.yaml
│
└── merger.yaml
```

### Правила заполнения **restricted.yaml** и примеры

1. Для удаления параметра из оригинального файла архива без добавления этого параметра с новым значением в `<название архива>/package/conf/constants/config/`**`restricted.yaml`** необходимо в **restricted.yaml**
конфигурационного репозитория данный параметр оставить без значения. Например:
    ```yaml
    secman:
      role:
    ```
2. Добавить новое значение для параметра.

#### Пример 1

Допустим, в оригинальном yaml файле необходимо поменять один из элементов переменной `value.ports.port2`. Ниже пример оригинального файла:

```yaml
value:
  ports:
    port1:
      - name: 8080-tcp
        port: 8080
        protocol: TCP
        targetPort: 8080
    port2:
      - name: 8080-tcp
        port: 8080
        protocol: TCP
        targetPort: 8080
      - name: 8086-tcp
        port: 8086
        protocol: TCP
        targetPort: 8086
      - name: 8087-tcp
        port: 8087
        protocol: TCP
        targetPort: 8087
    port3:
      - name: 8080-tcp
        port: 8080
        protocol: TCP
        targetPort: 8080
```

Тогда в **restricted.yaml** конфигурационного репозитория необходимо заполнить весь список параметра `port2`, указав для элемента новые значения:

```yaml
value:
  ports:
    port2:
      - name: "{{ port2.name }}"
        port: 8333
        protocol: "{{ port2.protocol }}"
        targetPort: 8333
      - name: 8086-tcp
        port: 8086
        protocol: TCP
        targetPort: 8086
      - name: 8087-tcp
        port: 8087
        protocol: TCP
        targetPort: 8087
```

Из оригинального файла архива удалится полностью параметр `port2`:

```yaml
value:
  ports:
    port1:
      - name: 8080-tcp
        port: 8080
        protocol: TCP
        targetPort: 8080
    port3:
      - name: 8080-tcp
        port: 8080
        protocol: TCP
        targetPort: 8080
```

В **restricted.yaml** по пути `<название архива>/package/conf/constants/config` появится параметр `port2` с новым значением:

```yaml
value:
  ports:
    port2:
      - name: "{{ port2.name }}"
        port: 8333
        protocol: "{{ port2.protocol }}"
        targetPort: 8333
      - name: 8086-tcp
        port: 8086
        protocol: TCP
        targetPort: 8086
      - name: 8087-tcp
        port: 8087
        protocol: TCP
        targetPort: 8087
```

#### Пример 2

Допустим, в оригинальном файле **example1.yaml** архива есть параметр `app.logger.http.path`, значение которого требуется обновить:

```yaml
app:
  logger:
    http:
      enabled: true
      host: "{{ global.endpoints.logger.dbank.geo.host1 }}"
      port: 81
      istio_endpoint_ref: logger
      path: logger-endpoint/v1/events
```

Также есть файл **example2.yaml**, где данный параметр тоже присутствует:

```yaml
app:
  logger:
    http:
      enabled: true
      host: "{{ global.endpoints.logger.dbank.geo.host2 }}"
      port: 82
      istio_endpoint_ref: logger
      path: logger-endpoint/v2/events
```

Необходимо занести новое значение в **restricted.yaml** конфигурационного репозитория:

```yaml
app:
  logger:
    http:
      path: logger-endpoint/v1/events/test_folder
```

После того как точка расширения отработает, оригинальные файлы архива будут выглядеть следующим образом:

##### example1.yaml

```yaml
app:
  logger:
    http:
      enabled: true
      host: "{{ global.endpoints.logger.dbank.geo.host1 }}"
      port: 81
      istio_endpoint_ref: logger
```
##### example2.yaml

```yaml
app:
  logger:
    http:
      enabled: true
      host: "{{ global.endpoints.logger.dbank.geo.host2 }}"
      port: 82
      istio_endpoint_ref: logger
```

В **restricted.yaml** по пути `<название архива>/package/conf/constants/config` появится параметр `app.logger.http.path` с новым значением:

```yaml
app:
  logger:
    http:
      path: logger-endpoint/v1/events/test_folder
```

#### Пример 3

Допустим, в оригинальных файлах **example3.yaml**, **example3_1.yaml** архива есть параметры, значения которых требуется обновить:

##### example3.yaml

```yaml
test1:
  test2: value2
  #comment
  test3:
    test4:
      key1: value1 #comment
      key2: value2
  #comment
  test5:
    - elem1: value1 #comment
    - elem2: value2 #comment
    - elem3: value3 #comment
```

##### example3_1.yaml

```yaml
test1:
  test2: value2
  #comment
  test3:
    test4:
      key1: value #comment
      key2: value
      key3: 123123
  #comment
  test5:
    - elem1
    - elem2
    - elem3
    - elem4
```
Обратите внимание, что параметр `test1.test5` присутствует в обоих файлах, но имеет разные типы данных в значении.

Необходимо занести новые значения в **restricted.yaml** конфигурационного репозитория:

##### restricted.yaml

```yaml
test1:
  test3:
    test4:
      key3: 1
      key4: 2
  test5:
    - elem1: new_value1
    - elem2: new_value2
    - elem3: new_value3
```

После того как точка расширения отработает, оригинальные файлы **example3.yaml**, **example3_1.yaml** архива будут выглядеть следующим образом:

##### example3.yaml

```yaml
test1:
  test2: value2
  #comment
  test3:
    test4:
      key1: value1 #comment
      key2: value2
  #comment
```

##### example3_1.yaml

```yaml
test1:
  test2: value2
  #comment
  test3:
    test4:
      key1: value #comment
      key2: value
  #comment
```

В **restricted.yaml** по пути `<название архива>/package/conf/constants/config` появятся указанные выше параметры с новыми значениями, которые были внесены в **restricted.yaml** конфигурационного репозитория. Обратите внимание, что параметр `test1.test5` содержит тот тип данных, что был указал в **restricted.yaml** конфигурации. Параметр `test1.test3.test4.key4` не был перенесен в **restricted.yaml** по пути `<название архива>/package/conf/constants/config`, так как этого параметра нет в оригинальных файлах архива:

##### restricted.yaml

```yaml
test1:
  test3:
    test4:
      key3: 1
  test5:
    - elem1: new_value1
    - elem2: new_value2
    - elem3: new_value3
```

### Правила заполнения **restricted.conf** и примеры

1. Для удаления параметра из оригинального файла архива без добавления этого параметра с новым значением в `<название архива>/package/conf/constants/config/`**`restricted.conf`** необходимо в **restricted.conf** конфигурационного репозитория данный параметр обозначить следующим образом:

    ```
    data-dictionary-manage.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.baseEjectionTime=NULL
    ```

2. Добавить новое значение для параметра:

    ```
    data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.readinessProbe.periodSeconds=1
    data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.resources.requests.cpu=1
    ```

Эти параметры удалятся из оригинальных файлов архива и появятся в `<название архива>/package/conf/constants/config/`**`restricted.conf`** с указанными выше значениями.

#### Пример

В архиве есть файл **example.conf**, который выглядит следующим образом:

```
data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.livenessProbe.initialDelaySeconds=120
data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.livenessProbe.periodSeconds=10
channel={{ fp_PRO }}
ufsparams.segment.id={{ SEGMENT_ID }}
operation.history.rest.client.timeOut=300
techbreak.root_topic_name=${techbreak.flag.${global.mq.interUnitConnectionFactory|}|{{ BLOCK_ID }}
jdbc.UFS_DICTIONARY_DB.user={{ TEST_CLASSIFIER }}
jdbc.UFS_DICTIONARY_DB.password={{ TEST_CLASSIFIER }}
```

Необходимо обновить некоторые значения параметров, а какие-то параметры просто удалить. Тогда заполняем параметры для обновления/удаления в **restricted.conf** конфигурационного репозитория:

```
data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.livenessProbe.initialDelaySeconds=NULL
data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.livenessProbe.periodSeconds=1
channel=NULL
ufsparams.segment.id={{ SEGMENT_ID_TEST }}
operation.history.rest.client.timeOut=30000
techbreak.root_topic_name=${techbreak.flag.${global.mq.interUnitConnectionFactory|}|{{ BLOCK_ID }}|{{ TEST_VALUE }}
ufsparams_parameter=value
```

После того как точка расширения отработает, оригинальный файл **example.conf** архива будет выглядеть следующим образом:

##### example.conf

```
jdbc.UFS_DICTIONARY_DB.user={{ TEST_CLASSIFIER }}
jdbc.UFS_DICTIONARY_DB.password={{ TEST_CLASSIFIER }}
```

В **restricted.conf** по пути `<название архива>/package/conf/constants/config` появятся параметры с новыми значениями. Параметры, значения которых были указаны как `NULL`, не переносятся в новый **restricted.conf**, а удаляются из оригинальных файлов архива:

##### restricted.conf

```
data-dictionary-load.ose.deployment.spec.template.spec.containers.data-dictionary-load.livenessProbe.periodSeconds=1
ufsparams.segment.id={{ SEGMENT_ID_TEST }}
operation.history.rest.client.timeOut=30000
techbreak.root_topic_name=${techbreak.flag.${global.mq.interUnitConnectionFactory|}|{{ BLOCK_ID }}|{{ TEST_VALUE }}
```

Параметр `ufsparams_parameter` хотя и указан в **restricted.conf** конфигурационного репозитория, но не появится в **restricted.conf** по пути `<название архива>/package/conf/constants/config`, так как не произошло совпадения по параметрам оригинального файла и **restricted.conf**. Параметры `jdbc.UFS_DICTIONARY_DB.user` и `jdbc.UFS_DICTIONARY_DB.password` не были указаны в **restricted.conf** конфигурационного репозитория как удаляемые/обновляемые, поэтому остались нетронутыми в **example.conf**.

### Подключение точки расширения `replace_parameters.sh`

```yaml
- name: script
  repo: ssh://git@<host>:<port>/dtds/extension_points.git      # URL репозитория, в котором находится файл с точкой расширения
  branch: develop                                              # ветка в репозитории, где находится файл с точкой расширения
  script_name: replace_parameters.sh                           # имя файла с точкой расширения
  stage: Unpack_solution                                       # наименование шага (stage), для которого включается точка расширения
  phase: 'after'                                               # этап (stage), на котором включается точка расширения
```

Доступный `stage` для подключения — `Unpack_solution` с фазой этапа `'after'`.
