# Пример заполнения конфигурационного файла merger.yml

В корне отдельного репозитория должен лежать файл merger.yml следующего содержания:

<!-- start-merger-yml -->

```yaml
build_history:
  builds:
    days: 100 # сколько дней хранить сборки
    num: 30 # сколько хранить сборок

tooling:                     # какие конкретно утилиты использовать из инструментария Jenkins
  jdk: openjdk-11.0.11_linux # версия JDK, которую будет использовать Maven для скачивания и загрузки компонентов
  maven: Maven 3.6.3         # версия Maven, которую использовать для скачивания и загрузки архивов
  npm: v7.5.0-linux-x64      # версия npm
  groovy: Groovy-3.0.7       # версия Groovy, которой будет объединяться дистрибутив, версия Groovy должна быть 3.x
  python: python3.8          # версия python, которая используется для запуска delivery-lite

version_suffix: -repacked-${BUILD_NUMBER} # суффикс загружаемого объединенного solution, по умолчанию равен "-repacked-${BUILD_NUMBER}"

version_prefix: prefix-${BUILD_NUMBER}-  # префикс загружаемого объединенного solution

config_masks: ["example.*", ..., "example*.*"] # маски конфигурационных файлов для поиска конфигурационных файлов, внутри которых старые версии нужно заменить на новые

# пути к файлам, исключаемые из распаковки, передаются через пробел; при наличии параметра в job EXCLUDE, приоритет отдается EXCLUDE
exclude: "*jar-with-dependencies.jar *data/xstream-1.4.13*"

repositories:
  solution:
    download: # адрес репозитория и credentials (Jenkins) для скачивания Solution
      url: https://nexus.<host-name>/nexus/content/repositories/Nexus_PROD_OUT/
      creds: demoCD
    upload:   # адрес репозитория и credentials для загрузки объединенного Solution
      url: https://nexus.<host-name>/nexus/content/repositories/Nexus_PROD_OUT/
      creds: demoCD
      groupId: 'Nexus_PROD.CI02210881_AS_EFS_DEVOPS_PIPELINE' # groupId, с которым артефакт будет загружен в Nexus
      artifactId: 'CI02210881_AS_EFS_DEVOPS_PIPELINE'         # artifactId, с которым артефакт будет загружен в Nexus
  maven:      #
    download: # здесь настройка того, откуда будут браться плагины для Maven
      url: http://nexus.<host-name>:<port>/nexus/content/repositories/central
      creds: demoCD
    upload:   # адрес репозитория для загрузки Maven артефактов (SDK)
      url: http://nexus.<host>:<port>/nexus/content/repositories/efs_release
      creds: demoCD
  npm:        # адрес репозитория для загрузки npm артефактов (SDK)
    url: https://nexus.<host-name>/nexus/content/repositories/some-npm-repo
    creds: demoCD
docker:
  registry:   # координаты registry для сборки и загрузки Docker-образов
    url: https://registry.<host-name>
    creds: <...>
  # путь для загрузки Docker-образов
  registry_path: efs-dev/ci01976100/ci02210881_as_efs_devops_pipeline_dev
  # путь к компоненту в registry, необязательное поле используется для проверки выкладки образов и наличия образов Sidecar, чтобы включить проверку, нужно уcтановить check_image_dependencies в true
  component_path: "nexus-cd"
  # Проверка выкладки образов и наличия образов Sidecar в registry
  check_image_dependencies: true
  # mapping базовых образов
  base_image_mapping:
    - from: .*some/regex.*
      to: registry.<host-name>/some_path/base_url
    - from: .*openjdk11.*
      to: registry.<host-name>/<...>/base/rhel7openjdk11:7.6-252.1561619826-86
  # mapping ссылок на образы (применяется, чтобы заменить ссылки на Sidecar)
  image_link_mapping:
    "mona/agent@sha256:[0-9a-f]{64}" : "mona/agent@sha256:<...>"
    "supa/client@sha256:[0-9a-f]{64}" : "supa/client@sha256:<...>"
  # массив ссылок на registry. Указываем все registry, откуда загружаем образы. Для доступа к registry используется credentials из параметра docker.registry.creds
  additional_registries:
    - "docker-release.registry.<host-name>"
    - "registry.<host-name>"
```

<!-- end-merger-yml -->
