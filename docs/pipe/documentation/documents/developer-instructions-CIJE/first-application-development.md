
# Разработка первого приложения с использованием программного компонента

## Оглавление

- [Настройка конфигурационных файлов в Jenkins](#настройка-конфигурационных-файлов-в-jenkins)
     - [Пример создания settings.xml](#пример-создания-settingsxml)
     - [Пример создания .npmrc](#пример-создания-npmrc)
- [Создание Jenkins job](#создание-jenkins-job)
- [Первичная настройка Jenkins job](#первичная-настройка-jenkins-job)
- [Подключение библиотеки без DPMPipelineUtils](#подключение-библиотеки-без-dpmpipelineutils)
- [Детали настройки статического анализа кода](#детали-настройки-статического-анализа-кода)
    - [Настройка SonarQube для проектов `Development Pipeline`](#настройка-sonarqube-для-проектов-development-pipeline)
        - [Подготовка к работе](#подготовка-к-работе)
        - [Настройка анализа при сборке дистрибутива](#настройка-анализа-при-сборке-дистрибутива)
        - [Настройки в settings.xml, pom.xml](#настройки-в-settingsxml-pomxml)
    - [Настройка SonarQube для PR](#настройка-sonarqube-для-pr)
    - [Настройка SonarQube в общем случае](#настройка-sonarqube-в-общем-случае)

## Настройка конфигурационных файлов в Jenkins

Создание конфигурационного файла производится с помощью функции Jenkins, которая называется **Config Files**:
1. В созданной области (папке) Jenkins перейти в **Config Files** → нажать на **Add a new Config**.
2. Выбрать **Type** конфигурационного файла.
3. В **ID** записать идентификатор, который затем будет указываться в файле ***pipeline.yml**. После чего нажать **Submit**.
4. Заполнить **content** для определенного типа конфигурационного файла.

### Пример создания settings.xml

Чтобы создать `settings.xml`, необходимо:
1. В качестве **Type** для создания нового конфигурационного файла выбрать `Maven settings.xml`.
2. Указать **ID** конфигурационного файла, например - `maven-settings`.
3. В поле ***content* необходимо добавить содержимое ***settings.xml*** (того, что используется для сборки артефактов), но без раздела `servers` (об этом далее).
4. Раздел `servers` в ***settings.xml*** заполняется в Jenkins с использованием **credentials**. Для их добавления необходимо воспользоваться кнопкой **Add** - следует указать корректные `serverId`, чтобы они совпадали с `ID` подключаемых репозиториев.

> Для загрузки дистрибутива во внешний репозиторий, определенный разделом [distribution](../developer-instructions-CIJE/configuration.md#настройка-блока-distribution) в `pipeline.yml`, необходимо заполнить соответствующие `serverId` в `settings.xml` (см. п.4) с правами на запись

Пример заполнения **_settings.xml_**:

<!-- start-settings-xml -->

```xml
<?xml version="1.0" encoding="UTF-8"?>
<settings xmlns="http://maven.apache.org/SETTINGS/1.0.0">
  <mirrors>
    <mirror>
      <id>central</id>
      <name>Mirror of public repositories</name>
      <url>https://nexus.mycompany.com/nexus/content/repositories/mirror-central</url>
      <mirrorOf>central</mirrorOf>
    </mirror>
  </mirrors>

    <profiles>
        <profile>
            <id>default</id>
            <activation>
                <activeByDefault>true</activeByDefault>
            </activation>
            <repositories>
                <repository>
                    <id>cdp</id>
                    <name>distribution repo</name>
                    <url>https://nexus.mycompany.com/nexus/content/repositories/distribution</url>
                </repository>
            </repositories>
        </profile>
    </profiles>

</settings>
```

<!-- end-settings-xml -->

### Пример создания .npmrc

Чтобы создать `.npmrc`, необходимо:
1. В качестве **Type** для создания нового конфигурационного файла выбрать `Npm config file`.
2. Указать **ID** конфигурационного файла, например - `npmrc`.
3. В поле ***content* необходимо добавить содержимое ***.npmrc*** проекта.

Пример заполнения **_.npmrc_**:

<!-- start-npmrc -->

```
//registry.host/path/to/repo/npm/:_authToken=<authToken> ; BASE64_STRING это строка из профиля пользователя. Инструкция по получению ниже
registry=https://registry.host/path/to/repo/npm/
audit=false
always-auth=true
fetch-retries=5
cafile=/local path/ca_root.pem ; Необходимо для проверки отношений доверия ресурсам, если сертификата нет, можно отключить проверку. Инструкция по получению находится ниже
strict-ssl=false ; Отключение проверки сертификата при ошибках доверия
save-exact=true ; Опционально для сохранения в package.json версии скачанного пакета (до максимально доступной патч версии(без ^))
```

<!-- end-npmrc -->

## Создание Jenkins job

Перед созданием Jenkins job должны быть выполнены шаги из раздела [Системные требования](../about/system-requirements.md), а также сформирован файл [pipeline.yml](../developer-instructions-CIJE/configuration.md#конфигурирование-пайплайна-pipelineyml). <br>
Для создания Jenkins job сборки необходимо в используемом пространстве (папке) Jenkins выбрать → **New Item** → указать имя Jenkins job и указать тип `Pipeline`.
После чего откроется страница настроек.

Ниже описаны необходимые настройки:
* Раздел `Pipeline` → Definition : `Pipeline script from SCM`.
* `Pipeline` → SCM : **Git**.
* `Pipeline` → SCM → Repositories → Repository URL : `ssh://git@<...>/ufs-pipeline.git` (SSH-адрес репозитория ufs-pipeline).
* `Pipeline` → SCM → Repositories → Credentials : Используйте SSH или USERPASS (для HTTPS) credentials используемой ТУЗ
* `Pipeline` → SCM → Branches to build → Branch Specifier (blank for 'any') : master.

> если требуется использование конкретной версии библиотеки, можно использовать соответствующий тег, например: `tags/1.4.1-*`

* Pipeline → Script Path → _pipeline.groovy_.
* Lightweight checkout → true.

  ![Создание Jenkins job сборки](resources/includeLib.png)

После сохранения Jenkins job появится возможность его запуска.

## Первичная настройка Jenkins job

В большинстве случаев какая-либо специальная настройка параметров Jenkins job не требуется. Все необходимые параметры
будут добавлены в Jenkins job при первом запуске:

| Параметр        | Описание                                                                                               |
| --------------- | ------------------------------------------------------------------------------------------------------ |
| `PLAYBOOKS`     | Сценарии запуска. Более подробно описано ниже                                                          |
| `CONFIG_REPO`   | Репозиторий с конфигурацией, в котором хранится pipeline.yml, а также остальные конфигурационные файлы |
| `CONFIG_BRANCH` | Ветка репозитория с конфигурацией                                                                      |
| `EMAIL_LIST`    | Список рассылки, для уведомлений о сборках                                                             |
| `GIT_CREDS`     | Переменная окружения, позволяющая изменить тип используемых учетных данных, указав Credentials ID другого типа. <br> Пример: <br> Тип `private key` в настройках задания Jenkins дополнили типом `UserPass` для подключения по HTTPS-протоколу. Тогда для клонирования каждого из репозиториев с исходными данными будут использоваться подходящие учетные данные в зависимости от типа полученной переменной `URL`. Если тип учетных данных совпадает с типом в настройках задания Jenkins, то приоритетным будет значение из данной переменной окружения |

В разделе [Настройка Jenkins job](../developer-instructions-CIJE/configuration.md#настройка-jenkins-job) приведен список настроек, которые могут быть использованы при настройке Jenkins job.

## Подключение библиотеки без DPMPipelineUtils

Существует также и другой вариант подключения библиотеки.

Для этого необходимо выбрать для пайплайна definition вариант `Pipeline script`.

После чего, в окне кода ввести следующие строки:

```groovy
def creds = 'ssh-tuz' // Используйте SSH/HTTPS credentials ТУЗ
def gitUrl = 'ssh://<...>/ufs-pipeline.git'  // Может быть установлена SSH/HTTPS ссылка
def branch = 'master'

def scm = [
    $class: 'GitSCM',
    branches: [[name: branch]],
    userRemoteConfigs: [[
        credentialsId: creds,
        url: gitUrl
        ]]
    ]

library identifier: "ufs-pipeline@$branch", retriever: legacySCM(scm)

ansiColor('xterm') {
    runPipeline(scm)
}
```

## Детали настройки статического анализа кода

### Настройка SonarQube для проектов `Development Pipeline`

#### Подготовка к работе

Для подготовки SonarQube к работе необходимо выполнить следующие действия:
1. Получить доступ к SonarQube.
2. Создать проектную область с помощью Jenkins:
    * Область в SonarQube (PROJECT_KEY) для maven проектов рекомендуется создавать по **GroupId:ArtifactId**.
3. Организовать доступ участников к проектной области.
4. Осуществить настройку анализа.
5. Осуществить настройку в файлах _settings.xml_, _pom.xml_.
6. Настроить SonarQube для PR.

> Для получения доступа необходимо выполнить вход в SonarQube. В таком случае используемая для входа учетная запись будет добавлена в SonarQube, после чего ее можно будет добавить в администраторы проекта при создании посредством Jenkins job

#### Настройка анализа при сборке дистрибутива

При подготовке к сканированию следует также добавить в свой проект Jenkins credential c типом (Kind) - **Secret text**.
Его идентификатор нужно указать в pipeline.yml в разделе [Настройка инструментов сборки](../developer-instructions-CIJE/configuration.md#настройка-инструментов-сборки) SonarQube

Для анализа в SonarQube используются следующие параметры в файле _pipeline.yml_:

| Параметр             | Описание                                                                                                                                                                                   | Значение по умолчанию |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------- |
| `sonarSkip`          | Необязательный параметр. Значение `true` указывается для модулей, не попадающих в пром и не требующих прохождения QG (например, _envelope ear_ для развертывания _jar_ на тестовые стенды) | `false`               |
| `sonarPomConfigured` | Необязательный параметр. Значение `true` указывается для запуска проверки SonarQube QG, достаточно выполнить `sonar:sonar`                                                                 | `false`               |

:::{attention}
Если не указаны параметры `sonarPomConfigured: true` или `sonar.projectKey` в properties в файле _pom.xml_, то в качестве `sonar.projectKey` прописывается название репозитория. Таким образом, подключение к SonarQube будет выполнено с названием репозитория. Если проект в SonarQube был создан с `GroupId:ArtifactId`, то Jenkins job не увидит проект в SonarQube без параметров `sonarPomConfigured: true` или `sonar.projectKey`.
:::

В файле _pipeline.yml_ в разделе **build** для сборки bh приложений можно указать следующую настройку - `sonar: {mainBranch: 'master'}`. По умолчанию **defaultbranch** - `develop`. Эта настройка необходима, если **defaultBranch** отличается.

```yaml
build:
- name: "app-1.bh"
  repo: "project/bh-app-1.git"
  branch: "release/pir1024"
  sonar: {mainBranch: 'master'}
  cmd: "clean test"
  outputs:
    - source: "./bh-app-1-ear/target/*.ear"
      dest: "package/bh"
  builder: mvn
```

В параметрах Jenkins job можно указать **SONAR_DISABLED**.
+ Если глобально необходимо пропустить SonarQube, то можно указать параметр **SONAR_DISABLED**, также данный параметр выключает ожидание ответа от сонара.
  :::{attention}
  В случае с параметром **SONAR_DISABLED** у сборки не появится флаг `ci_ok`, а следовательно, она не попадет на ПСИ.
  :::

Также существует возможность установить собственную настройку SonarQube с помощью параметра **sonar_cmd** в файле _pipeline.yml_ в блоке **build** для приложений bh.

Например: `sonar_cmd: "sonar:sonar -Dsonar.login=token -Dsonar.branch.name=ufs-pipieline-test"`.
Данная строка полностью будет воспроизведена при запуске пайплайна, как есть. Другие параметры будут взяты из файла _pom.xml/settings.xml_.
В параметре Jenkins job можно указать версию JDK для анализа в сонаре через строковый параметр **SONAR_JDK**. По умолчанию используется версия `JDK_1.8_121_Linux`.

#### Настройки в settings.xml, pom.xml

В файле _settings.xml_ можно указать:

```xml
<settings>
    <profile>
        <id>sonar</id>
        <activation>
            <activeByDefault>true</activeByDefault>
        </activation>
        <properties>
            <sonar.host.url>${env.SONAR_HOST_URL}</sonar.host.url>
            <sonar.login>${env.SONAR_AUTH_TOKEN}</sonar.login>
    </profile>
</settings>
```

> Для первоначального анализа проекта необходимо выполнить запуск на `master` ветке. Для этих целей можно создать тестовый Jenkins job с типом `Pipeline` или запустить из командной строки с указанием своих данных. В случае если была проведена настройка в файлах pom.xml, settings.xml, то в Jenkins job достаточно `mvn sonar:sonar`:
>
> `mvn sonar:sonar -Dsonar.host.url=https://sonar.example/sonar -Dsonar.login=SONAR_TOKEN -Dsonar.projectName=ProjectName`

В файле _pom.xml_ указываются следующие данные:
+ sonar.projectKey

Мультимодульные проекты — это проекты, выделяемые в том случае, когда в головном файле _pom.xml_ указывается несколько модулей в разделе **modules**, например:

```xml
    <modules>
        <module>name-exchange-bh</module>
        <module>name-exchange-war</module>
        <module>name-exchange-ear</module>
    </modules>
```

Для мультимодульных проектов лучшее решение — использовать проект с ключом `groupId:artifactId`.

```xml
  <properties>
  <sonar.java.source>1.8</sonar.java.source>
  <sonar.projectKey>${project.artifactId}</sonar.projectKey>
  <sonar.host.url>${env.SONAR_HOST_URL}</sonar.host.url>
  <sonar.login>${env.SONAR_AUTH_TOKEN}</sonar.login>
</properties>
```

В случае с многомодульными проектами Maven возможно возникновение рекурсии и переполнение стека с ошибкой `StackOverflowError`. Причиной ошибки может быть установленное в корневом **POM** свойство `<sonar.projectKey>projectKey</sonar.projectKey>`.
При `WorkDirectoriesInitializer.cleanAllWorkingDirs` рекурсии по проекту вычисляется ключ для каждого модуля, однако это происходит путем чтения свойства **sonar.projectKey**. Поскольку это одинаковое значение для каждого модуля, рекурсия никогда не завершается и стек переполняется.

Исправление заключается в добавлении `<sonar.moduleKey>${project.artifactId}</sonar.moduleKey>` к корневому POM, который оценивает разные значения для каждого подмодуля и, таким образом, позволяет завершить рекурсию.
В этом случае можно указать **sonar.projectKey** в виде `${project.groupId}:${project.artifactId}`:

```xml
   <properties>
   <sonar.java.source>1.8</sonar.java.source>
   <sonar.projectKey>${project.groupId}:${project.artifactId}</sonar.projectKey>
   <sonar.moduleKey>${project.artifactId}</sonar.moduleKey>
   <sonar.host.url>${env.SONAR_HOST_URL}</sonar.host.url>
   <sonar.login>${env.SONAR_AUTH_TOKEN}</sonar.login>
   </properties>
```

Для немультимодульных проектов запись осуществляется в виде `<sonar.projectKey>${project.groupId}:${project.artifactId}</sonar.projectKey>` или можно указать **sonarPomConfigured**: `true` в файле _pipeline.yml_ для каждого репозитория **bh**.

```xml
<properties>
  <sonar.java.source>1.8</sonar.java.source>
  <sonar.projectKey>${project.artifactId}</sonar.projectKey>
  <sonar.host.url>${env.SONAR_HOST_URL}</sonar.host.url>
  <sonar.login>${env.SONAR_AUTH_TOKEN}</sonar.login>
</properties>
```
> Область в SonarQube (PROJECT_KEY) необходимо создавать по `GroupId:ArtifactId`.

Если данные для проекта явно не указаны в файле _settings.xml_, то они берутся из корневого файла _pom.xml_. Ключ проекта будет сформирован как `groupId:artefactId`. В случае не указывания данных в _pom.xml_ ключ по умолчанию будет формироваться с названием репозитория, т.е. область в SonarQube ищется по названию репозитория в **bh**.
Ключ проекта может быть указан непосредственно в файле _settings.xml_ с помощью параметра **sonar.projectKey** (однако это не работает для многомодульных проектов, поскольку будет собран только первый POM).

Также Maven можно вызывать с параметрами, добавив при этом собственные данные в **sonar-project.properties**:

```
sonar.projectKey=
sonar.projectName=
sonar.projectVersion=${project.version}
sonar.sources=*/src
sonar.language=java
sonar.sourceEncoding=UTF-8
sonar.java.binaries=*/target/classes
sonar.locale=ru_RU
```

### Настройка SonarQube для PR

Maven может также быть вызван с параметрами при добавлении собственных данных в **Properties**:
```
sonar.projectKey=
maven.compiler.sources=
maven.compiler.target=
sonar.branch.name=${PULL_REQUEST_FROM_BRANCH}
sonar.branch.target=${PULL_REQUEST_TO_BRANCH}
sonar.login=$SONAR_TOKEN
sonar.host.url=https://<domain>-sonarqube.example.ru
```

Настройки, которые при этом необходимо указать в файле _settings.xml_:

```xml
<profile>
    <id>sonar</id>
    <activation>
        <activeByDefault>true</activeByDefault>
    </activation>
    <properties>
        <sonar.host.url>${env.SONAR_HOST_URL}</sonar.host.url>
        <sonar.login>${env.SONAR_AUTH_TOKEN}</sonar.login>
    </properties>
</profile>
```

### Настройка SonarQube в общем случае

Пример настройки SonarQube. Подробнее о том, как задать значение tool name, можно прочитать в разделе [Поиск инструментов сборки](../developer-instructions-CIJE/faq.md#поиск-инструментов-сборки).

```groovy
def onDistrib(app, distr) {
  nodejs(configId: 'test.app.npmrc', nodeJSInstallationName: 'v7.5.0-linux-x64') {
    sh 'npm ci'
    sh 'npm run build'
    withEnv(["PATH+SCANNER=${tool name: 'SonarQube_Scanner'}"]) {
      sh "sonar-scanner -Dsonar.host.url=${env.SONAR_HOST_URL} -Dsonar.login=${env.SONAR_AUTH_TOKEN} -Dsonar.projectKey=my-app"
    }
  }
}

return wrapJenkinsfile(this)
```
