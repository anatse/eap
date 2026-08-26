# Компоненты программного компонента

| Название компонента        | Ответственность компонента                                                   |
|----------------------------|------------------------------------------------------------------------------|
| Distrib                    | Объект, инкапсулирующий сохранение различных типов артефактов в дистрибутив. |
| generateJenkinsFile        | Генерация Jenkinsfile из _pipeline.yml_.                                     |
| runPipeline                | Точка входа в сборку дистрибутива, выполнение всех шагов сборки.             |
| processDownloads           | Обработка артефактов загружаемых извне.                                      |
| Confluence                 | Загрузка документов из Confluence и экспорт страниц Confluence в Word.       |
| DockerfileBuilder          | Сборка Docker образов.                                                       |
| Git                        | Исполнение Git команд.                                                       |
| ufs_init                   | Инициализация библиотеки.                                                    |
| MvnBuilder                 | Сборка Maven приложений из _pipeline.yml_.                                   |
| NpmBuilder                 | Сборка NPM приложений из _pipeline.yml_.                                     |
| ParallelBuilder            | Параллельная сборка объектов фабрики.                                        |
| BuilderFactory             | Создание объекта сборочной фабрики.                                          |
| ufs_stage                  | Обертка над Jenkins stages.                                                  |
| wrapJenkinsfile            | Точка входа для самостоятельного использования Jenkinsfiles.                 |
| Builder                    | Интерфейс для сборки приложения с использованием объекта класса Distrib.     |
| JenkinsfileBuilder         | Сборка приложений на основе Jenkinsfile.                                     |
| ContainerBuilder           | Сборка контейнеров на основе Dockerfile.                                     |
| BuildKit                   | Сборка контейнеров с использованием BuildKit.                                |
| Container                  | Абстрактный класс для сборки контейнеров.                                    |
| Docker                     | Сборка контейнеров с использованием Docker.                                  |
| DockerBuildX               | Сборка контейнеров с использованием Docker BuildX.                           |
| ExtensionAPI               | API для точек расширения предоставляющее доступ к конфигурации сборки.       |
| Globals                    | Хранит глобальные константы и пути для сборки и развертывания.               |
| UFSResultException         | Исключение для обработки результатов с дополнительной информацией.           |
| Sonar                      | Интеграция и управление анализом кода в SonarQube.                           |
| Template                   | Управление шаблонами Ansible и их параметрами.                               |
| Meta                       | Взаимодействие с API сервиса SW.META для отправки логических моделей данных. |
| StepsJenkins               | Обертка для работы с Jenkins Script.                                         |
| Steps                      | Интерфейс для определения шагов в пайплайне Jenkins.               |
| AbstractMavenRepo          | Абстрактный класс для работы с Maven-репозиториями.                          |
| MultipleServices           | Агрегация репозиториев для загрузки и выгрузки артефактов.                   |
| RepositoryService          | Интерфейс для работы с репозиториями Maven.                                  |
| Jenkins                    | Реализация взаимодействия с удаленным Jenkins через REST API.                |
| JenkinsResult              | Получение данных о результате запуска сборки.                                |
| FlatXml                    | XML-парсер для работы в Sandbox.                                             |
| AddDescription             | Формирование и добавление описания сборки в Jenkins.                         |
| updateVersionConf          | Управление актуализацией конфигурации version.conf.                          |
| securityChecks             | Выполнение сканирования кода с использованием SAST и OSS.                    |
| legacyMavenCoordinates     | Обработка артефактов и обновление их параметров в зависимости от типа.       |
| analyzeDependencies        | Анализ зависимостей Docker-образов с использованием инструмента Syft.        |
| propagateRNFromBinaries    | Генерация и загрузка Release Notes.                                          |
| updateDistribYAML          | Обновление версии зависимостей в distrib.yaml на основе версии binaries.     |
| makeReleaseNotes           | Генерация и добавление Release Notes в архив дистрибутива.                   |
| CheckDistrib               | Проверка состава собранного дистрибутива на соответствие.                    |
| generateSBOMCyclonedx      | Анализ зависимостей сборочных проектов и генерация SBOM.                     |
| generateSBOMTrivy          | Анализ зависимостей и генерация SBOM с использованием Trivy и CycloneDX.     |
| gettingConfigXml           | Получение конфигурационного файла config.xml Jenkins job.                    |
| makeDistrForInstallEIP     | Подготовка дистрибутива для установки EIP с учетом структуры каталогов.      |
| MoveDockerfile             | Перемещение Dockerfile и других в директорию Docker.                         |
| shell                      | Выполнение bash команд с учетом окружения Node.js, Maven и SSH.              |
| std5Binaries               | Подготовка параметров архивации бинарных файлов для соответствия std5.       |
| std5Configuration          | Подготовка архивации конфигурационных файлов для соответствия стандарту.     |
| std19Sdk                   | Подготовка архивации для соответствия стандарту.                             |
| transformDistrib           | Класс для трасформации дистрибутива.                                         |
