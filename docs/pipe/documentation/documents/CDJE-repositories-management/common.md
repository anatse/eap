# Собственный дистрибутив common

## Подготовительные работы

Перед тем как приступать к созданию дистрибутива (репозитория) необходимо выполнить следующие шаги:

1. Создать проектную область в Nexus.
2. Создать репозиторий для хранения исходного кода.
3. Настроить вебхук для связи с Jenkins (необходим для выпуска новой версии common при выполнении `merge pull request` в ветку `master`).  
   ![](./resources/1.png)  
   ![](./resources/2.png)  
4. Создать Jenkins job для выпуска новой версии дистрибутива. Параметры Jenkins job:
  - Удалять устаревшие сборки. Указать, сколько хранить результат сборки:  
    ![](./resources/3.png)
  - Параметризованная сборка:  
   ![](./resources/4.png)  
   где, `EMAIL_LIST` (тип параметра - Multi-line String Parameter) - почтовые адреса для рассылки оповещений о сборке новой версии дистрибутива (опциональный параметр);  
   `UPDATE_DEPENDENCIES` (тип параметра - Boolean Parametr) в значении `true` - автоматически обновлять версию базового дистрибутива common.
  - Prepare an environment for the run:
    ![](./resources/5.png)  
    где, `DEPLOY` в значении `true` - публиковать результат сборки в Nexus (обязательный параметр);  
    `REPOSITORY_URL` - адрес репозитория, используемый в письме с результатами сборки (опциональный параметр);  
    `CHANGELOG_IGNORE_COMMITS_WITHOUR_ISSUE` в значении `false` - не добавлять в changelog коммиты без ссылки на задачу в комментарии (опциональный параметр);  
    `MAVEN_SETTINGS_CONFIG` - имя настройки Maven (опциональный параметр, задается в настройках Jenkins);  
    `MAVEN` - версия Maven (опциональный параметр);  
    `AGENT_LABEL` - название Jenkins slave (опциональный параметр).
  - Build with BitBucket Push and Pull Request Plugin.  
    ![](./resources/6.png)  
    Trigger для запуска сборки после загрузки изменений в основную ветку - опциональный параметр, если он не настроен, то Jenkins job будет запускаться вручную.  
  - `Pipeline` - выгрузка исходных кодов и скрипта сборки из репозитория.  
    ![](./resources/7.png)
5. Создать конфигурацию Maven  
   В папке с Jenkins job или родительской папке необходимо создать конфигурацию (кнопка config files → add new config → Maven settings.xml):  
   ```xml
   <?xml version="1.0" encoding="UTF-8"?>
   <settings xmlns="http://maven.apache.org/SETTINGS/1.0.0"
             xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
             xsi:schemaLocation="http://maven.apache.org/SETTINGS/1.0.0 http://maven.apache.org/xsd/settings-1.0.0.xsd">

     <interactiveMode>false</interactiveMode>

     <mirrors>
       <mirror>
       <id>mirror-nexus-public</id>
       <name>All public repositories</name>
       <url><...></url>
       <mirrorOf>central</mirrorOf>
      </mirror>
     </mirrors>

     <profiles>
      <profile>
        <id>ufs-devops-repositories</id>
        <repositories>
          <repository>
            <id>Nexus_PROD</id>
            <url><...></url>
          </repository>
          <repository>
            <id>release</id>
            <url><...></url>
          </repository>
          <repository>
            <id>snapshot</id>
            <url><...></url>
            <releases>
              <enabled>false</enabled>
            </releases>
            <snapshots>
              <enabled>true</enabled>
            </snapshots>
          </repository>
        </repositories>
      </profile>
    </profiles>

    <activeProfiles>
      <activeProfile><...></activeProfile>
    </activeProfiles>

   </settings>
   ```
   Добавить credentials (`user:password`) для репозиториев `Nexus_PROD`, `release`, `snapshot`.  
   Необходимо создать Jenkinsfile в корне Bitbucket репозитория common:  
   ```
   def version = "master"
   library identifier: "selflib@${version}", retriever: legacySCM([
   $class : "GitSCM",
   userRemoteConfigs: [[credentialsId: "${scm.userRemoteConfigs[0].credentialsId}", url: "<...>"]],
   branches : [[name: "${version}"]]
   ])
   buildCommonDistr(
   "confluencePageId" : "?????????"
   )
   ```
   Опциональные параметры для запуска Jenkins job (`buildCommonDistr`):
   - `confluencePageId` - ID страницы в Confluence (если страницы еще нет, то ее можно создать и подставить ID в параметр);
   - `agentLabel` - название slave для исполнения кода;
   - `userPassCred` - secret, используемый для доступа по API к Bitbucket и Nexus;
   - `mavenVersion` - версия Maven;
   - `mavenSettingsId` - название файла конфигурации Maven в Jenkins (настраивается на уровне директории Jenkins в разделе Config Files);
   - `changeLogRepositoryURL` - название репозитория для вывода в changelog и формировании ссылки на коммиты;
   - `mailingList` - список email для рассылки changelog (можно задать в настройках Jenkins job - параметр в настройках будет иметь более высокий приоритет).

## Настройка выпуска новых версий дистрибутива common

Jenkins job для выпуска common можно запускать вручную, а также при выполнении `merge pull request`. Процесс выпуска нового дистрибутива через Pull Request выглядит следующим образом:

1. Создать ветку, выполнить инициализационный коммит в удаленный репозиторий.
2. В репозитории открыть соответсвующую страницу репозитория common.  
   ![](./resources/8.png)  
3. Выбрать нужную ветку и создать Pull Request в ветку `master` и выполнить `merge`.
4. При выполнении `merge` будет произведен запуск Jenkins job сборки common. Результаты ее выполнения можно посмотреть в UI Jenkins job:  
   ![](./resources/9.png)  

## Добавление проверки синтаксиса файлов subsystems.json

1. В настройках репозитория дистрибутива common нужно добавить вебхук. В параметре **Events** → **Pull request** отметьте пункты `Opened` и `Modified`:  
   ![](./resources/10.png)  
   ![](./resources/11.png)  
2. Создать Jenkins Job с типом pipeline:  
   ![](./resources/12.png)   
3. В настройках выбрать **Properties Content** и указать следующие параметры:  
   ![](./resources/13.png)  
   где `REPOSITORY_URL` — ссылка на репозиторий common.  
4. Настроить триггер для запуска сборки Jenkins job:  
   ![](./resources/14.png)  
5. Заполнить секцию `pipeline`:
   - выбрать вариант **pipeline from scm**, указать ssh ссылку на репозиторий common, в поле **Additional Behaviours**; 
   - выбрать опцию **merge before build**, в **Branch to merge** to указать **master**;
   - в поле `Branches to build` указать `${BITBUCKET_SOURCE_BRANCH}`, в **Script Path** указать `JenkinsfileValidation`.  
   ![](./resources/15.png) 

   > Файлы subsystems необходимо хранить в папке src/main/resources/common/subsystems

6. При создании/обновлении Pull Request запустится Jenkins job, после чего на странице Pull Request появится результат сборки:  
   ![](./resources/16.png)
7. В настройках репозитория создайте правило для Pull Request, ограничивающее слияние, если сборка Jenkins job завершился с ошибкой:
   ![](./resources/17.png)
8. В репозиторий common добавьте файл JenkinsfileValidation со следующим содержимым:  
   ```
   def version = "V1.65"
   library identifier: "selflib@${version}", retriever: legacySCM([
   $class           : "GitSCM",
   userRemoteConfigs: [[credentialsId: "${scm.userRemoteConfigs[0].credentialsId}", url: "ssh://git@<hos-name>:<port>/devopsefs/common-ci.git"]],
   branches         : [[name: "${version}"]]
   ])
   validateCommonDistr("schema_path": "target/unpack/CI01027901_AS_EFS_Installer.Common/common/subsystems/subsystems-schema.json")
   ```

:::{important}
Если Jenkins job не запускается автоматически при создании Pull Request, то необходимо сделать первый запуск вручную.
Для этого в настройках в секции `pipeline` нужно указать ветку `master` (главное, чтобы в репозиторий common был добавлен файл JenkinsfileValidation) и запустить Jenkins job вручную.
После этого необходимо вернуть настройку ветки на исходное значение `${BITBUCKET_SOURCE_BRANCH}`. После этого Jenkins job будет запускаться автоматически при открытии Pull Request.
:::
