# Пример заполнения конфигурационного файла **environment.yml**

В корне отдельного репозитория должен лежать файл **environment.yml** следующего содержания:

<!-- start-environment-yml -->

```yaml
repositories:
  central:          # адрес репозитория — зеркала central, учетная запись по умолчанию - ci
    src: http://nexus.<host-name>:<port>/nexus/content/repositories/central
    creds: demoCD   # для репозиториев можно указывать учетную запись по отдельности
  solution:         # адрес репозитория, где лежат solutions
    src: https://nexus.<host-name>/nexus/content/repositories/Nexus_PROD_OUT/
  cd:               # адрес репозитория, куда раскладывать дистрибутивы
    src: https://nexus.<host-name>/nexus/content/repositories/Nexus_PROD
  maven:
    upload:         # адрес репозитория для загрузки Maven артефактов (SDK)
      src: http://nexus.<host-name>:<port>/nexus/content/repositories/efs_release
      creds: demoCD
  npm:              # адрес репозитория для загрузки npm артефактов (SDK)
    src: https://nexus.<host-name>/nexus/content/repositories/some-npm-repo
    creds: demoCD
gitRepositories:    # mapping на репозитории для загрузки компонентов Solution типа git. Будут загружены все компоненты, для которых существует mapping на репозиторий. В случае отсутствия mapping для одного или нескольких компонентов сборка помечается как unstable.
  repoId1:
    src: ssh://git-server/project/repo.git
    creds: demoCD_ssh
credentials:
  ci: demoCD        # учетная запись для доступа к Maven-репозиторию, чтобы выгружать плагины Maven (для взаимодействия с репозиториями)
  cd: demoCD        # учетная запись для загрузки дистрибутивов в Nexus
  solution: demoCD  # учетная запись для скачивания solution
  ssh: demoCD_ssh   # SSH-учетная запись, под которой будут загружаться дистрибутивы с репозиторияими
java:               # настройка инструментария
  jdk: openjdk-11.0.11_linux
  maven: Maven 3.6.3
  npm: v7.5.0-linux-x64
# расширение текущей функциональности job с помощью точек расширения
extensions:
# конфигурация для точки расширения, код которой находится в параметре cmd
  - cmd:
      - "if [[ $DISTRIB_NAME == $mask ]]; then echo 0; else exit 1; fi;"
      - "mkdir -p unpack; unzip -d unpack $DISTRIB_NAME; rm -rf $DISTRIB_NAME; cd unpack;"
      - "mkdir -p ./unpack/package/conf/openshift/"
      - "cp -r ./unpack/package/conf/k8s/base/ ./unpack/package/conf/openshift/"
      - "cp -rf ./unpack/package/conf/k8s/overrides/openshift/ ./unpack/package/conf/openshift/"
      - "rm -rf ./unpack/package/conf/k8s"
      - "cd unpack; zip -r ./$DISTRIB_NAME ./package/*; mv $DISTRIB_NAME ../"
    stage: 'Publish_distribs'     # наименование этапа (stage), для которого включается точка расширения
    phase: 'before'               # шаг этапа (stage), на котором включается точка расширения
    mask: "*_CFG_ALL-distrib.zip" # маска дистрибутива, для которого будет выполняться код точки расширения из параметра cmd
# конфигурация для точки расширения, код которой находится в скачиваемом файле
  - name: script
    repo: ssh://git@<space>:7998/cije/jenkinsfiles.git # URL репозитория, в котором находится файл c точкой расширения
    branch: SUFSCI-360          # ветка в репозитории, где находится файл с точкой расширения
    script_name: check.sh       # имя файла с точкой расширения
    stage: 'Download_Solution'  # наименование этапа (stage), для которого включается точка расширения
    phase: 'after'              # шаг этапа (stage), на котором включается точка расширения
    creds: ssh_tech_creds       # ID credentials, необходимо указать, если нужно переопределить credentials по умолчанию для скачивания файла с точкой расширения
```

<!-- end-environment-yml -->
