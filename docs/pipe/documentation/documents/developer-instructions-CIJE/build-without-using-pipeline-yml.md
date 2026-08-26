# Сборка без использования pipeline.yml

Предусмотрена возможность использования библиотеки без файла ***pipeline.yml*** или с перезаписью параметров, указанных в нем.

Например, требуется временно поменять ТУЗ для выгрузки в Nexus без лишних коммитов или изменить настройки Maven. Для этого необходимо подключить библиотеку `ufs-pipeline`, выбрав вместо `Pipeline script from SCM` пункт `Pipeline script`.

## Пример заполнения `Pipeline script`

```groovy
def creds = 'sshTechCreds' //используйте SSH Credentials ТУЗа
def gitUrl = 'ssh://git@hostname:port/ufs_ci/ufs-pipeline.git' // используемая библиотека
def branch = 'master'

// Объект системы контроля версий, оставляете как здесь
def scm = [
    $class: 'GitSCM',
    branches: [[name: branch]],
    userRemoteConfigs: [[
        credentialsId: creds,
        url: gitUrl
        ]]
    ]

// Подключение библиотек
library identifier: "ufs-pipeline@$branch", retriever: legacySCM(scm)
@Library('DPMPipelineUtils@1.4') _

// Конфигурационный файл с заданными параметрами
def pipelineMaven = [maven:[settings_id: "test.app.settings", home: "Maven 3.5.2", jdk: "JDK_1.8_72_Linux"]]

// Запуск пайплайна
runPipeline(scm, pipelineMaven)
```
