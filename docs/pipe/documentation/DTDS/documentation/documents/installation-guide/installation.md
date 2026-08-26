# Создание Jenkins job сборки

Необходимо создать четыре экземпляра Jenkins job.

В созданной области (папке) Jenkins в меню слева необходимо выбрать **New Item**, ввести имя и выбрать тип **Pipeline**.

После этого перейти в конфигурацию Jenkins job и подключить нужную библиотеку:
+ В разделе `Pipeline` в поле **Definition** выбрать из выпадающего списка `Pipeline script from SCM`.
+ Для **SCM** выбрать `Git`.
+ Для каждой из Jenkins job необходимо отдельно указать:

  1. Для Jenkins job Solution Packer:

     + В качестве **Repository URL** указать `ssh://git@solution-packer.git`.
     + **Credentials** – ID этой учетной записи.
     + В поле **Script path** ввести `packer.groovy`.

  2. Для Jenkins job _solution-publisher_ :

     + В качестве **Repository URL** указать `ssh://git@solution-packer.git`.
     + **Credentials** – ID этой учетной записи.
     + В поле **Script path** ввести `publisher.groovy`.

  3. Для Jenkins job Solution Merger:

     + В качестве **Repository URL** указать `ssh://git@solution-merger.git`.
     + **Credentials** – ID этой учетной записи.
     + В поле **Script path** ввести `merge.groovy`.

  4. Для Jenkins job Solution Unpacker:

     + В качестве **Repository URL** указать `ssh://git@solution-unpacker.git`.
     + **Credentials** – ID этого учетной записи.
     + В поле **Script path** ввести `unpackSolution.groovy`.

При первом запуске Jenkins job появятся параметры с описанием. Часть параметров имеют значения по умолчанию (при необходимости их можно переопределить), некоторые – необходимо будет заполнить самостоятельно.

Для установки конкретной версии компонента необходимо в параметрах Jenkins job в разделе **SCM** → в поле **Branch Specifier** указать необходимую для использования версию – `tag` и нажать **Сохранить**.
Соответствие версий `tag` – версиям релизов компонента представлено в таблице в **Руководстве по установке** основной документации на продукт Platform V DevOps Tools (DOT).
![](./resources/tags_2.png){width=800px}

Ниже перечислены параметры для заполнения для создаваемых экземпляров Jenkins job.

1. Для Jenkins job Solution Packer:

   + **COMPONENTS** = `'GroupId:ArtifactId:Type:Classifier:Version'` используемого дистрибутива, скопировать из Nexus, раздел **Usage** → *Apache Buildr*.
   + **NEXUS_CRED** = ТУЗ с доступом на загрузку компонентов и на загрузку Solution.
   + **ARTIFACT_ID** = Solution ARTIFACT_ID.
   + **VERSION** = Версия Solution. При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}`.
     > Например, `1.3.0-${BUILD_NUMBER}`.

2. Для Jenkins job _solution-publisher_ :
   + **COMPONENTS** = `'GroupId:ArtifactId:Type:Classifier:Version'` используемого дистрибутива, скопировать из Nexus, раздел **Usage** → **Apache Buildr**.
   + **NEXUS_CRED** = ТУЗ с доступом на скачивание компонентов и на загрузку Solution.
   + **ARTIFACT_ID** = Solution ARTIFACT_ID.
   + **VERSION** = Версия Solution. При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}`.
     > Например, `1.3.0-${BUILD_NUMBER}`.
   + **SBERSIGN_CRED** = ТУЗ с доступом к shared с установленным **Sber Sign**.

3. Для Jenkins job Solution Merger:

   + **CONFIG_REPO** = Адрес репозитория с конфигурацией.
   + **CONFIG_BRANCH** = Ветка репозитория с актуальной конфигурацией.
   + **ARTIFACT_ID** = Solution ARTIFACT_ID.
   + **VERSION** = Версия Solution. При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}`.
   > Например, `1.3.0-${BUILD_NUMBER}`.
   + **EXCLUDE** = Файлы, исключаемые из распаковки.
   + **dpmPhaseID** = Параметр, позволяющий запускать Jenkins job из конвейеров **dpm**.

4. Jenkins job Solution Unpacker:

   + **CONFIG_REPO** = Адрес репозитория с конфигурацией.
   + **CONFIG_BRANCH** = Ветка репозитория с актуальной конфигурацией.
   + **ARTIFACT_ID** = Solution ARTIFACT_ID.
   + **VERSION** = Версия Solution. При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}`.
   > Например, `1.3.0-${BUILD_NUMBER}`.
