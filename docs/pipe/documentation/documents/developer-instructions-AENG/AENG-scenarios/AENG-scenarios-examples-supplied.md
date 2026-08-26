# Поставляемые с компонентом AutoInstaller (AENG) сценарии

Начиная с версии 1.9.1, AENG может содержать в комплекте и обрабатывать не только скрипты-примеры, но и полноценные сценарии.

Для использования сценария необходимо передать в Jenkins Job три параметра: `confRepo`, `confBranch` и `confDir`.
Эти параметры служат для указания репозитория с конфигурацией. Сценарий берется из репозитория с кодом AENG,
в то время как остальные файлы (например, `installer.properties`) берутся из репозитория конфигурации.
В репозиторий конфигурации также записывается служебный файл.

Один из рекомендованных способов передачи параметров — реестр сценариев.
В этом случае в качестве параметров передаются: ссылка, ветка и путь до файла сценария (указывает на сценарий в репозитории AENG).
Параметры репозитория конфигурации передаются в качестве параметров реестра.
Их можно указать hidden, так как эти параметры редко меняются.

## Сценарии миграции сценариев и обновления сценария миграции сценариев
Пути до сценариев:
- `./assembly/src/main/resources/commonSteps/scenario/mirgator_update/dynamic_registry.json` — сценарий обновления реестра сценариев;
- `./assembly/src/main/resources/commonSteps/scenario/mirgator/mirgation.json` — сценарий миграции.

### Сценарий миграции сценариев
Для выполнения миграции необходимо прописать в репозитории конфигурации:
- файл **installer.properties** / **installer.yaml**;
- файл секретов (опционально, при необходимости);
- файл **migration-rules.yaml**.

В качестве параметров прописываются:

| Переменная                                             | Значение по-умолчанию                  | Назначение                                          |
|--------------------------------------------------------|----------------------------------------|-----------------------------------------------------|
| `scenario.migrator.migratorDistrib.nexusUrl`           | берется из `installer.nexus.full.url`  | адрес Nexus с дистрибутивом Installer.Migration`*`              |
| `scenario.migrator.migratorDistrib.repoId`             | берется из `installer.nexus.repo`      | ID репозитория дистрибутива Installer.Migration              |
| `scenario.migrator.migratorDistrib.groupId`            | нет                                    | группа дистрибутива Installer.Migration                      |
| `scenario.migrator.migratorDistrib.artifactId`         | нет                                    | артефакт дистрибутива Installer.Migration                     |
| `scenario.migrator.migratorDistrib.version`            | нет                                    | версия дистрибутива Installer.Migration                       |
| `nexusUser`                                            | нет                                    | пользователь для подключения к Nexus                |
| `nexusPass`                                            | нет                                    | пароль для подключения к Nexus                      |
| `scenario.migrator.migratorDistrib.migratorJar`        | нет                                    | путь расположения Installer.Migration в директории сценария   |
| `scenario.migrator.scenarioDistrib.nexusUrl`           | берется из `installer.nexus.full.url`  | адрес Nexus с Installer.Migration дистрибутивом сценария    |
| `scenario.migrator.scenarioDistrib.repoId`             | берется из `installer.nexus.repo`      | ID репозитория дистрибутива Installer.Migration               |
| `scenario.migrator.scenarioDistrib.groupId`            | нет                                    | группа мигрируемого дистрибутива                    |
| `scenario.migrator.scenarioDistrib.artifactId`         | нет                                    | артефакт мигрируемого дистрибутива                  |
| `gui.custom_modules.migrator.scenarioDistrib.version`  | нет                                    | версия мигрируемого дистрибутива                    |
| `repoUrl`                                              | нет                                    | корневой адрес, в который производится миграция     |
| `gui.targetRepo`                                       | нет                                    | путь до репозитория, в который производится миграция |
| `gui.targetBranch`                                     | нет                                    | ветка, в которую производится миграция              |
| `gui.custom_modules.migrator.softMode.enabled`         | `false`                                | флаг включения режима "мягкой миграции"             |
| `scenario.migrator.softMode.branchSuffix`              | нет                                    | суффикс, добавляемый к ветке мигрируемого сценария  |
| `gui.custom_modules.migrator.diffBranch.enabled`       | `false`                                | флаг создания ветки с отличиями в версиях           |
| `scenario.migrator.diffBranch.branchSuffix`            | нет                                    | суффикс, добавляемый к ветке отличий                |

`*` Installer.Migration входит в дистрибутив компонента Deploy tools (CDJE).

Посредством флага `gui.custom_modules.migrator.softMode.enabled`, можно включить режим мягкой миграции. В этом случае будет создана отдельная
ветка для миграции и pull request в целевую ветку. Администратор после выполнения сценария миграции должен будет проверить, какие изменения будут внесены
в процессе миграции и подтвердить или отклонить их.

## Сценарии Orch Job

Путь до сценариев:
- `./assembly/src/main/resources/commonSteps/scenario/orch/runOrch.json` — сценарий запуска функциональности Orch Job.

### Настройка сценария

Для выполнения сценария необходимо прописать:
1. В репозитории конфигурации:
   - файл **installer.properties** / **installer.yaml**;
   - файл секретов (опционально, при необходимости);
   - файл со списком ролей (опционально, для создания RoleBinding).

2. В репозитории common (на уровне выбранной директории блока):
   - файл **multiСluster.json**;
   - файл **environment.json**.

Файл реестра заполняется в соответствии с разделом ["Реестр сценариев"](AENG-scenarios_registry.md).
Пример заполнения данного файла поставляется в дистрибутиве AENG по пути: `./assembly/src/main/resources/examples/orch/registry.json`.

Требуется переопределить параметры:
- `scenarioGitUrl` — репозиторий со сценарием.
- `confRepo` — репозиторий с конфигурацией для сценария Orch.
- `confBranch` — ветка репозитория конфигурации.

Пример заполнения конфигурационного файла поставляется в дистрибутиве AENG по пути: `./assembly/src/main/resources/examples/orch/installer.properties`.

Параметры конфигурационного файла:

- `registryUrl` — репозиторий файла реестра;
- `registryBranch` — ветка репозитория файла реестра;
- `registryFolder` — директория, в которую будет копироваться репозиторий файла реестра;
- `pathToRegistry` — путь до файла репозитория;

- `commonUrl` — репозиторий common;
- `commonBranch` — ветка common-репозитория;
- `commonFolder` — директория, в которую будет копироваться common-репозиторий;

- `blockFolder` — директория, содержащая блоки
- `stend` — тип стенда (по умолчанию: `__default`);
- `pathToMultiCluster` — путь к файлу **multiСluster.json** (относительно директории блока);
- `pathToEnvironment` — путь к файлу **environment.json** (относительно директории блока);
- `pathToRole` - путь/наименование файла со списком ролей в репозитории реестра.

Можно настроить собственные значения по умолчанию, а также вынести сюда дополнительные параметры при необходимости.

Пример заполнения файла ролей поставляется в дистрибутиве AENG по пути: `./assembly/src/main/resources/examples/orch/roles.json`.

Параметры файла ролей:
```json
{
  "roles": [
    {
      "name": "<Имя>",
      "type": "<Тип>",
      "sa": "<ServiceAccount>",
      "sa_namespace": "<Namespace>"
    }
  ]
}
```

В данном сценарии выбирается:
- **Блок/директория** — путь в common-репозитории, относительно которого будет считываться multiCluster.json и environment.json.
- **Тенант** (`tenant`) — данные из environment.json, которыми будет параметризоваться multiCluster.json.
- **Кластер** (`clusters`) — кластеры, для которых будут выполнены следующие сценарии.
- **Список неймспейсов** (`namespaces`) — пространства имен.
- **Список чекбоксов ролей, для которых будет создан RoleBinding**. Генерируется на основе указанного в параметре `pathToRole` файла ролей.
- Три чекбокса для запуска соответствующих сценариев:
   - **Plug_to_Synapse_Service_Mesh_CP**: Скрипт для подключения указанных пространств имен к контрольной панели Istio.
     Работает только с Synapse ServiceMesh Cooperator (версии 3.9 с cooperator или 4.10 и выше).
     - Если пространство имен подключено к другой контрольной панели Istio, то скрипт завершится с ошибкой. В ошибке будет представлен список таких пространств имен.
     - Если пространство имен не подключится к контрольной панели за отведенное время (60 секунд), то пространство имен будет отключено и скрипт завершится с ошибкой.
     При этом остальные пространства имен, если корректно подключились, останутся подключенными.
   - **Unplug_from_Synapse_Service_Mesh_CP**: Скрипт для отключения указанных пространств имен от контрольной панели Istio.
     Работает только с Synapse ServiceMesh Cooperator (версии 3.9 с cooperator или 4.10 и выше).
     - Если пространство имен подключено к другой контрольной панели Istio, то скрипт завершится с ошибкой. В ошибке будет представлен список таких пространств имен.
     - Если пространство имен не отключится от контрольной панели за отведенное время (60 секунд), то пространство имен будет отключено и скрипт завершится с ошибкой.
     При этом остальные пространства имен, если корректно отключились, останутся отключенными.
   - **List_all_projects_in_Synapse_Service_Mesh_CP**: Скрипт для получения списка подключенных к контрольной панели Istio пространств имен.
     Работает только с Synapse ServiceMesh Cooperator (версии 3.9 с cooperator или 4.10 и выше).

Из файла **multiCluster.json** будут считаны следующие параметры:
- `datacenters.{{cluster}}.apiServer` — адрес кластера;
- `datacenters.{{cluster}}.tokenCred` — строка подключения к HashiCorp для получения токена;
- `datacenters.{{cluster}}.controlPlaneIstiodService` - контрольная панель Istio.

Файл **installer.properties** или **installer.yaml** заполняется аналогично обычным сценариям.


## Сценарии очистки проектов Kubernetes

Путь до сценария запуска очистки проектов Kubernetes/OpenShift: `./assembly/src/main/resources/commonSteps/scenario/ose/oseClean.yaml`.

### Настройка сценария

Для выполнения сценария необходимо прописать:
1. В репозитории конфигурации:
   - файл **installer.properties** / **installer.yaml**;
   - файл секретов (опционально, при необходимости);

2. В репозитории common (на уровне выбранной директории блока):
   - файл **multiСluster.json**;
   - файл **environment.json**;
   - файл **subsystem.json**.

Файл реестра заполняется в соответствии с разделом ["Реестр сценариев"](AENG-scenarios_registry.md).
Пример заполнения данного файла поставляется в дистрибутиве AENG по пути: `./assembly/src/main/resources/examples/ose/registry.json`.

Требуется переопределить параметры:
- `scenarioGitUrl` — репозиторий со сценарием;
- `confRepo` — репозиторий с конфигурацией для сценария очистки ресурсов Kubernetes/OpenShift;
- `confBranch` — ветка репозитория конфигурации.


Пример заполнения конфигурационного файла поставляется в дистрибутиве AENG по пути: `./assembly/src/main/resources/examples/ose/installer.properties`.

Параметры конфигурационного файла:

- `registryUrl` — репозиторий файла реестра;
- `registryBranch` — ветка репозитория файла реестра;
- `registryFolder` — директория, в которую будет копироваться репозиторий файла реестра;
- `pathToRegistry` — путь до файла репозитория;

- `commonUrl` — репозиторий common;
- `commonBranch` — ветка common-репозитория;
- `commonFolder` — директория, в которую будет копироваться common-репозиторий;

- `blockFolder` — директория, содержащая блоки
- `stend` — тип стенда (по умолчанию: `__default`);
- `pathToMultiCluster` — путь к файлу **multiСluster.json** (относительно директории блока);
- `pathToEnvironment` — путь к файлу **environment.json** (относительно директории блока);
- `pathToSubsystem` — путь к файлу **subsystems.json** (относительно директории блока).

Дополнительные фильтры очистки ресурсов:
- `apiVersion` — удалить объекты только с заданным `apiVersion`;
- `keep` — не удалять указанные объекты (формат: `<type>:<name>,-//-`);
- `keep_labels` — не удалять объекты с заданными метками (формат: `label=value,-//-`);
- `keep_annotations` — не удалять объекты с заданными аннотациями (формат: `annotation=value,-//-`).

В данном сценарии выбирается:
- **Блок/директория** — путь в common-репозитории, относительно которого будет считываться **multiCluster.json** и **environment.json**.
- **Подсистема** (`subsystem`) — данные из **subsystem.json**, которыми будет параметризоваться **multiCluster.json**.
- **Тенант** (`tenant`) — данные из **environment.json**, которыми будет параметризоваться **multiCluster.json**.
- **Кластер** (`clusters`) — кластеры, для которых будут выполнены следующие сценарии.
- Список чекбоксов, указывающих на типы, которые нужно очистить.
- Наименования ресурсов, соответствующих каждому типу для выборочной очистки.
- Дополнительные условия выбора ресурсов для очистки указываются в конфигурационном файле.


Из файла multiCluster.json будут считаны следующие параметры:
- `datacenters.{{cluster}}.apiServer` — адрес кластера;
- `datacenters.{{cluster}}.tokenCred` — строка подключения к HashiCorp для получения токена;
- `datacenters.{{cluster}}.namespace` - - неймспейс (проект).

Файл **installer.properties** / **installer.yaml** заполняется аналогично обычным сценариям.
