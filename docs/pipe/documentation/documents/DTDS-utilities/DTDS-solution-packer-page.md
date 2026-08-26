# Работа с утилитой Solution packer

## Утилита Solution packer

Solution packer представляет собой Jenkins job с типом `Pipeline`, предназначенный для сборки и передачи Solution.

### Описание процесса

Пайплайн является частью процесса **Передачи дистрибутива ППО внешней разработки в Nexus**.

Основные шаги:
* Сборка Solution
    * Сборка компонентов из Nexus.
    * Разделение их на **owned**, **party** и **vendor** части.
    * Загрузка этих частей Solution в Nexus.
* Передача Solution в стороннюю организацию
    * Создание пакета содержащего составные части Solution.
    * Получение цифровой подписи этого пакета.
    * Передача пакета в стороннюю организацию.

### Пререквизиты

* Наличие рабочей области в Jenkins-CI.
* Наличие ТУЗ для загрузки компонентов и загрузки Solution в Nexus.
* Если необходимо выполнить передачу в банк, следует зарегистрировать КЭ используемого Solution в банке.

### Настройка пайплайна

* Перейдите в рабочую область Jenkins и выберите **New Item**, создайте новый Job с типом `Pipeline`;
* Подключите предоставляемый репозиторий как **shared library**, выбрав в настройках пайплайна из выпадающего списка `Pipeline script from SCM`;
    ```{important}
    Обязательно подключайте репозиторий по протоколу SSH.
    ```
* Укажите название скрипта:
    * для сборки — `packer.groovy`;
    * для передачи — `publisher.groovy`.
* После первой успешной сборки пайплайна появятся параметры настройки Jenkins job;
* Последующие запуски сборки позволят увидеть параметры с описанием.

```{important}
:title: На что обратить внимание:

* Чтобы быстро и правильно заполнить параметр `COMPONENTS`, необходимо выбрать в Nexus используемый дистрибутив и в меню справа в разделе **Usage** выбрать **Apache Buildr**.
  Далее необходимо для каждого компонента скопировать полученные значения отдельно друг от друга (столбиком).

  Пример:

    ```
    'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-bin'
    'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-cfg'
    ```

* **NEXUS_CRED** — User/Pass credential в Jenkins должен иметь доступы как на чтение компонентов, так и на загрузку Solution.
* **SBERSIGN_CRED** — на текущий момент коммунальный ТУЗ для доступа к сервису подписания
  дистрибутивов (при наличии данного сервиса).
* Solution будет иметь classifier `'distrib'` и расширение `'.zip'`.
```

### Используемые переменные окружения

| Наименование                         | Описание                                       |
| ------------------------------------ | ---------------------------------------------- |
| `DEPENDENCY_RESOLVER_CONFIGS`        | Ссылка на конфигурации для Dependency Resolver |
| `DEPENDENCY_RESOLVER_CONFIGS_BRANCH` | Ветка с конфигурациями для Dependency Resolver |
| `DEPENDENCY_RESOLVER_BRANCH`         | Ветка с Dependency Resolver                    |

## Список точек расширения Solution packer по умолчанию

### Точка расширения `sbomCycloedx`

`sbomCycloedx` — точка расширения, в которой выполняется сборка SBOM при помощи универсальной утилиты **cdxgen**.

Доступные параметры:
1. Отключение производится путем заполнения переменной окружения `DISABLE_SBOM_CYCLONEDX` любым значением или указанием в файле конфигурации поля `enabled: false`.
2. Классификатор для SBOM должен настраиваться в параметре Solution Packer `SBOM_CLASSIFIER`, по умолчанию должно использоваться значение `cyclonedx-distrib`.

#### Описание работы точки расширения

Точка расширения выполняет загрузку SBOM JSON-файлов для каждого компонента после их разделения на `stage: Split_solution`, если такой SBOM существует в Nexus.
Загруженные JSON-файлы добавляются в архив **owned**.

В результате будет получена следующая структура:

```
PPP-x.y.z-owned-distrib.zip
│
├── ССС1-bin-x.y.z-distrib.zip
├── ССС1-bin-x.y.z.pom
├── ССС1-bin-x.y.z-cyclonedx[-distrib].json
│
├── ССС1-cfg-x.y.z-distrib.zip
├── ССС1-cfg-x.y.z.pom
│
├── ССС2-bin-x.y.z-distrib.zip
├── ССС2-bin-x.y.z.pom
├── ССС2-bin-x.y.z-cyclonedx[-distrib].json
│
├── report.json
│
└── hash-trace.json
```

## Пример заполнения конфигурационного файла **config.json**

В корне отдельного репозитория должен лежать файл **config.json** следующего содержания:

<!-- start-config-json -->

```json
{
  "common": {
    "vendor": {
      "filenames": [
        "*ibm*.jar"
      ],
      "paths": [
        "**package/bh/data-dictionary-load-web.jar",
        "**/bh/**/mock-mmt-cloud-26.2.2.jar"
      ],
      "dir": [
        "**/package/conf",
        "**/__MACOSX"
      ],
      "hashes": {
        "<...>": "spring"
      }
    },
    "party": {
      "filenames": [
        "core*.jar"
      ],
      "paths": [
      ],
      "dir": [
        "**/pl/**/lang"
      ],
      "hashes": {
      }
    }
  },
  "java": {
    "useMavenCentral": true,
    "getLicenses": true
  },
  "include": ["*.zip","*.war","*.ear", "*.tar*", "*.jar", "*.js"],
  "exclude": ["*jar-with-dependencies.jar"]
}
```

<!-- end-config-json -->
